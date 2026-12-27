//! El arranque de las gráficas que no son Renoir ni Cezanne: se reconocen por
//! sus bloques, se toma la imagen que dejó el firmware y se preparan los
//! búferes y las medidas. Los motores arrancan aparte (`encender`), cuando su
//! microcódigo se puede leer: suele estar en un disco que todavía no abre, y la
//! imagen no lo espera. Mientras tanto, las operaciones 2D van por el procesador.
//!
//! Hasta tener reconocido el chip no se escribe nada en el aparato, así que
//! con uno desconocido la imagen básica del firmware sigue.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::{Avisos, Causa, Firmware};
use nv::{Aparato, Error, Recurso};

use crate::arranque::{AVISO_INTERRUPCION, Equipo, Etapas, apartar};
use crate::base::chips::Version;
use crate::base::descubrimiento::Tabla;
use crate::base::memoria::{Memorias, Vram};
use crate::base::registros::Mmio;
use crate::base::{Mapa, aparato, bios, chips, descubrimiento};
use crate::dcn::vista::Vista;
use crate::enlace::{Pantalla, SinMotores};
use crate::gfx::v9::aceleracion::Aceleracion;
use crate::gfx::v9::dibujo::Dibujo;
use crate::gmc::v9::gart::Gart;
use crate::interfaz::{Bloque, Falla, Microcodigo, R, Registros};
use crate::motor::conjunto::Conjunto;
use crate::motor::generacion;
use crate::motor::mes::Bases;
use crate::motor::microcodigo;
use crate::motor::motores::Motores;
use crate::motor::perfil::Perfil;
use crate::motor::tarjeta;
use crate::motor::hubs;
use crate::smu::energia::Energia;

/// Identificador del bloque de pantalla en la tabla de descubrimiento.
const PANTALLA: u16 = 271;
/// Identificador del bloque de video en la tabla de descubrimiento.
const VIDEO: u16 = 12;

/// Lo que la tabla del chip dice para el video comprimido.
pub struct DelVideo {
    /// La versión del motor, si el chip lo trae entero.
    pub motor: Option<Version>,
    pub graficos: Version,
}

/// Lo del final de la memoria de video que se deja para el firmware: la tabla
/// de descubrimiento y las zonas de sus procesadores. Es más de lo que ocupan;
/// la medida exacta no se le pregunta al microcódigo.
const FINAL_DEL_FIRMWARE: u64 = 64 << 20;

/// Toma la gráfica y lo que se pueda usar de ella. La que no muestra nada entra
/// sin pantalla: dibuja, calcula y copia. `None` si no se reconoce o si muestra
/// algo que no se entiende: entonces la imagen queda como estaba.
pub fn arrancar(
    etapas: &mut Etapas,
    aparato: Aparato,
    memoria_fisica: Option<&Recurso>,
    firmware: &Firmware,
    avisos: &Avisos,
) -> Option<(Equipo, DelVideo)> {
    let aparato::Abierto { aparato, identidad, bar0, registros, campanas } = etapas.anotar(
        "aparato",
        aparato::abrir(aparato).map(|abierto| {
            let detalle = format!(
                "{}; {} MiB del BAR 0, BAR 5 de {} KiB",
                aparato::describir(&abierto.identidad),
                abierto.bar0.largo() >> 20,
                abierto.registros.largo() >> 10
            );
            (abierto, detalle)
        }),
    )?;
    let mut regs = Mmio::nuevo(registros, campanas);
    let mut tabla = etapas.anotar(
        "bloques del chip",
        chips::tabla(&regs, &bar0, identidad.aparato).map(|t| {
            let detalle = format!("por {}; {} bloques", t.origen, t.ips.len());
            (t, detalle)
        }),
    )?;
    let gc = tabla.version(Bloque::Gc);
    let chip = etapas.anotar(
        "chip",
        gc.and_then(chips::reconocer)
            .map(|c| (c, format!("{}, gráficos {:?}", c.nombre, gc.unwrap_or_default())))
            .ok_or_else(|| Falla::nueva(format!("no soportado: una gráfica con el bloque de gráficos {:?}", gc))),
    )?;
    regs.fijar_bases(tabla.bases());
    let video = DelVideo {
        motor: tabla.version(Bloque::Vcn).filter(|_| !tabla.cosechado(VIDEO, 0)),
        graficos: gc.unwrap_or_default(),
    };

    // La ROM se lee antes de poner la vista, que toma para sí el SMUIO.
    let rom = tabla.version(Bloque::Smuio).and_then(chips::registros_rom).filter(|_| !chip.integrada);
    let bios::Bios { rom, mut atom, origen } = etapas.anotar(
        "BIOS de video",
        bios::leer_general(&aparato, &identidad, &regs, rom, &bar0, memoria_fisica).map(|b| (b, String::from("leído"))),
    )?;
    etapas.resultado("BIOS de video, origen", Ok(format!("«{}» de la {}", atom.nombre(), origen)));

    // Con otra gráfica en marcha el firmware no enciende esta: lo hace su BIOS.
    if !chip.integrada && tarjeta::sin_encender(&regs, &atom) {
        etapas.anotar("encendido de la tarjeta", tarjeta::encender(&regs, &mut atom).map(|d| ((), d)))?;
    }
    if tabla.video == 0 {
        let tamano = descubrimiento::memoria_de_video(&regs);
        tabla.video = etapas.anotar("tamaño de la memoria de video", tamano.map(|v| (v, format!("{} MiB", v >> 20))))?;
    }

    let dmu = tabla.version(Bloque::Dmu).filter(|_| !tabla.cosechado(PANTALLA, 0));
    let vista = etapas.anotar(
        "motor de pantalla",
        match dmu {
            Some(v) => Vista::de(v)
                .map(|x| {
                    let detalle = x.describir();
                    (Some(x), detalle)
                })
                .ok_or_else(|| Falla::nueva(format!("no soportado: un motor de pantalla {:?}", v))),
            None => Ok((None, String::from("este chip no tiene"))),
        },
    )?;
    let con_pantalla = vista.is_some();
    let con_cursor = vista.as_ref().is_some_and(Vista::con_cursor);
    if let Some(vista) = vista {
        regs.poner_vista(vista);
    }
    let regs = Rc::new(regs);

    let bar0: Rc<Mapa> = Rc::new(bar0);
    let mmhub = tabla.version(Bloque::Mmhub);
    let vram = etapas.anotar(
        "memoria de video",
        match mmhub.and_then(hubs::registro_base_video) {
            Some(registro) => Vram::con_base_en(&regs, registro, bar0, tabla.video).map(|v| {
                let detalle = format!("{} MiB en {:#x}, {} visibles", v.total >> 20, v.base, v.visible >> 20);
                (v, detalle)
            }),
            None => Err(Falla::nueva(format!("no soportado: un concentrador de memoria {:?}", mmhub))),
        },
    )?;

    let pantalla = if con_pantalla {
        etapas.anotar(
            "pantalla",
            Pantalla::tomar_del_firmware(&*regs, &mut atom, con_cursor).and_then(|p| match (p.estado_actual(), p.modo_actual()) {
                (Some((m, s)), _) => {
                    let detalle = format!("el firmware muestra {}×{} desde {:#x}; se usa ese modo", m.ancho, m.alto, s.direccion);
                    Ok((Some(p), detalle))
                }
                // Encender una salida pide poner un modo, que aquí no se puede.
                (None, None) => Ok((None, String::from("ninguna salida encendida: se usa sin pantalla"))),
                (None, Some(m)) => Err(Falla::nueva(format!(
                    "el firmware muestra {}×{} con una imagen que no se sabe describir: se le deja",
                    m.ancho, m.alto
                ))),
            }),
        )?
    } else {
        None
    };
    let detalle = apartar(&vram, Some(&atom), pantalla.as_ref());
    vram.apartar(vram.total.saturating_sub(FINAL_DEL_FIRMWARE), FINAL_DEL_FIRMWARE, "lo del firmware al final de la memoria");
    etapas.resultado("reservas de la memoria de video", Ok(detalle));
    let memorias = Memorias::nueva(vram, regs.clone());
    let memorias = if chips::hdp_invalida(&tabla) { memorias } else { memorias.sin_invalidar() };
    let testigo = etapas.anotar(
        "testigo de la memoria de video",
        memorias.reservar_video(4096, 4096).map(|t| (t, String::from("para saber al despertar si se conservó"))),
    );
    let energia = etapas.anotar(
        "medidas",
        tabla
            .version(Bloque::Mp1)
            .ok_or_else(|| Falla::nueva("la tabla no nombra el procesador de energía"))
            .and_then(|v| Energia::nueva(&*regs, &memorias, v, gc.unwrap_or_default())),
    );
    let aceleracion = etapas.anotar(
        "aceleración",
        Aceleracion::nueva(&SinMotores, &memorias).map(|a| (a, String::from("por el procesador"))),
    );
    let general = etapas.anotar("versiones de los motores", General::nuevo(&regs, &chip, &identidad, &tabla, firmware));
    let interrupcion = etapas.anotar(
        "interrupción",
        avisos
            .clave(AVISO_INTERRUPCION)
            .map_err(Falla::from)
            .and_then(|clave| aparato::interrupcion(&aparato, avisos.puerto(), clave))
            .map(|i| (i, String::from("MSI"))),
    );
    let mut equipo = Equipo {
        regs,
        memorias,
        bios: rom,
        atom: Some(atom),
        pantalla,
        motores: None,
        aceleracion,
        dibujo: None,
        interrupcion,
        microcodigo: Vec::new(),
        testigo,
        aparato,
        chip,
        general,
        energia,
    };
    if encender(&mut equipo, etapas).is_none() && equipo.general.is_some() {
        etapas.resultado("motor gráfico", Ok(String::from("espera su microcódigo, en un paquete que todavía no se abrió")));
    }
    Some((equipo, video))
}

/// Lo que hace falta para encender los motores, y si ya se intentó.
pub struct General {
    generacion: Rc<generacion::General>,
    bases: Bases,
    firmware: Firmware,
    intentado: bool,
}

impl General {
    fn nuevo(regs: &Mmio, chip: &chips::Chip, identidad: &aparato::Identidad, tabla: &Tabla, firmware: &Firmware) -> R<(General, String)> {
        let perfil = Perfil::de(chip, identidad, tabla)?;
        let cinco = |bloque| {
            let mut v = [0; 5];
            v.iter_mut().zip(regs.bases(bloque)).for_each(|(a, b)| *a = *b);
            v
        };
        let general = General {
            generacion: Rc::new(generacion::General::nueva(perfil)?),
            bases: Bases { graficos: cinco(Bloque::Gc), memoria: cinco(Bloque::Mmhub), avisos: cinco(Bloque::Osssys) },
            firmware: firmware.clone(),
            intentado: false,
        };
        Ok((general, perfil.texto()))
    }

    /// Reserva y arranca los motores sobre la GART ya encendida.
    pub fn motores(&self, regs: &Rc<Mmio>, gart: Rc<Gart>, memorias: &Memorias, microcodigo: &[Microcodigo]) -> R<Motores> {
        let compartidos: Rc<dyn Registros> = regs.clone();
        // Tras perder la corriente, el motor gráfico no contesta hasta el reparto.
        self.generacion.abrir_grafico(false);
        let conjunto = Conjunto::iniciar(compartidos, gart, self.generacion.clone(), self.bases, memorias, microcodigo)?;
        Ok(Motores::General(Box::new(conjunto)))
    }

    /// El microcódigo del chip. `None`: el paquete que lo trae no se abrió.
    fn leer_microcodigo(&self) -> R<Option<(Vec<Microcodigo>, String)>> {
        let mut lista = Vec::new();
        let mut faltan = String::new();
        for pedido in microcodigo::archivos(&self.generacion.perfil)? {
            let mut causas: Vec<String> = Vec::new();
            for archivo in &pedido.archivos {
                match self.firmware.leer_ya(&format!("amdgpu/{archivo}.bin")) {
                    Ok(datos) => {
                        lista.push(Microcodigo { nombre: String::from(pedido.papel), datos });
                        causas.clear();
                        break;
                    }
                    Err(f) if f.causa == Causa::Sistema(Error::DebeEsperar) => return Ok(None),
                    Err(f) => causas.push(f.texto),
                }
            }
            if causas.is_empty() {
                continue;
            }
            let texto = causas.join("; ");
            if pedido.preciso {
                return Err(Falla::nueva(format!("falta el microcódigo «{}»: {texto}", pedido.papel)));
            }
            faltan += &format!("; sin «{}»: {texto}", pedido.papel);
        }
        let detalle = format!("{} archivos{}", lista.len(), faltan);
        Ok(Some((lista, detalle)))
    }
}

/// Enciende los motores si su microcódigo ya se puede leer. `None` si todavía
/// no, o si ya se intentó. Un fallo no toca la imagen: lo que hacían los
/// motores sigue por el procesador.
pub fn encender(e: &mut Equipo, etapas: &mut Etapas) -> Option<R<()>> {
    let general = e.general.as_mut().filter(|g| !g.intentado)?;
    let leido = match general.leer_microcodigo() {
        Ok(None) => return None,
        Ok(Some(l)) => Ok(l),
        Err(f) => Err(f),
    };
    general.intentado = true;
    Some(encender_con(e, etapas, leido))
}

fn encender_con(e: &mut Equipo, etapas: &mut Etapas, leido: R<(Vec<Microcodigo>, String)>) -> R<()> {
    let no = || Falla::nueva("los motores no arrancaron (ver el informe)");
    let microcodigo = etapas.anotar("microcódigo", leido).ok_or_else(no)?;
    let general = e.general.as_ref().ok_or_else(no)?;
    let dominio = aparato::habilitar_dma(&e.aparato).map(|d| (d, String::from("dominio de DMA propio")));
    let dominio = etapas.anotar("DMA y bus maestro", dominio).ok_or_else(no)?;
    let gart = e.memorias.iniciar_gart_con(dominio, general.generacion.clone());
    let gart = gart.map(|g| (g, String::from("memoria del sistema al alcance de la gráfica")));
    let gart = etapas.anotar("GART", gart).ok_or_else(no)?;
    e.microcodigo = microcodigo;
    let motores = general.motores(&e.regs, gart, &e.memorias, &e.microcodigo);
    let motores = motores.map(|m| (m, String::from("memoria reservada; sus etapas siguen")));
    let motores = etapas.anotar("motor gráfico", motores).ok_or_else(no)?;
    let mut malas = 0u32;
    for (nombre, r) in motores.etapas() {
        malas += u32::from(r.is_err());
        etapas.resultado(&format!("motor gráfico, {nombre}"), r);
    }
    // La anterior solo usaba el procesador: no deja nada pendiente.
    let aceleracion = Aceleracion::nueva(&motores, &e.memorias).map(|a| (a, String::from("con la gráfica")));
    if let Some(a) = etapas.anotar("aceleración con la gráfica", aceleracion) {
        e.aceleracion = Some(a);
    }
    if motores.arquitectura().is_some() {
        let dibujo = Dibujo::nuevo(&motores, &e.memorias).map(|d| (d, String::from("sombreadores cargados")));
        e.dibujo = etapas.anotar("dibujo", dibujo);
    }
    e.motores = Some(motores);
    if malas == 0 { Ok(()) } else { Err(Falla::nueva(format!("{malas} etapas de los motores fallaron (ver el informe)"))) }
}
