//! El arranque de las gráficas que no son Renoir ni Cezanne: se reconocen por
//! sus bloques, se toma la imagen que dejó el firmware y se preparan los
//! búferes y las medidas. Los motores arrancan aparte (`avanzar`), cuando su
//! microcódigo se puede leer: suele estar en un disco que todavía no abre, y la
//! imagen no lo espera. Mientras tanto, las operaciones 2D van por el procesador.
//! Lo lee un hilo, y después cada parte del arranque es un aviso que el módulo
//! se manda a sí mismo: entre una y otra, el servicio atiende a sus clientes.
//!
//! Hasta tener reconocido el chip no se escribe nada en el aparato, así que
//! con uno desconocido la imagen básica del firmware sigue.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::{Avisos, Causa, Firmware};
use nv::sinc::Mutex;
use nv::tiempo::Duracion;
use nv::{Aparato, Error, Recurso};

use crate::atom::Atom;
use crate::arranque::{AVISO_INTERRUPCION, Equipo, Etapas, apartar};
use crate::base::chips::Version;
use crate::base::descubrimiento::Tabla;
use crate::base::memoria::{Memorias, Vram};
use crate::base::registros::Mmio;
use crate::base::{Con, Mapa, aparato, bios, chips, descubrimiento};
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
use crate::smu::encendido::{self, Preparado};
use crate::smu::energia::{Buzon, Energia, buzon_de};

/// Identificador del bloque de pantalla en la tabla de descubrimiento.
const PANTALLA: u16 = 271;
/// El del procesador de imagen de cámara (ISP).
const ISP: u16 = 44;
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
    if let Some(vista) = vista {
        // Las tarjetas que no lo dicen llevan uno de 100 MHz.
        let cristal_khz = atom.pantalla().map(|i| i.referencia_pantalla_khz).ok().filter(|&k| k != 0).unwrap_or(100_000);
        regs.poner_vista(vista, cristal_khz);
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
            Pantalla::tomar_general(&*regs, &mut atom).and_then(|(p, motivo)| {
                let como = match motivo {
                    Some(f) => format!("; solo con la señal del firmware: {}", f),
                    None => String::new(),
                };
                match (p.estado_actual(), p.modo_actual()) {
                    (Some((m, s)), _) => {
                        let detalle = format!("el firmware muestra {}×{} desde {:#x}{}", m.ancho, m.alto, s.direccion, como);
                        Ok((Some(p), detalle))
                    }
                    (None, _) if !p.solo_firmware() => {
                        Ok((Some(p), String::from("el firmware no dejó ninguna imagen que se entienda; se puede encender")))
                    }
                    (None, None) => Ok((None, format!("ninguna salida encendida: se usa sin pantalla{}", como))),
                    (None, Some(m)) => Err(Falla::nueva(format!(
                        "el firmware muestra {}×{} con una imagen que no se sabe describir: se le deja{}",
                        m.ancho, m.alto, como
                    ))),
                }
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
    let general = etapas.anotar("versiones de los motores", General::nuevo(&regs, &chip, &identidad, &tabla, avisos));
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
    if let Some(g) = equipo.general.as_mut() {
        match leer_microcodigo(&g.generacion.perfil, firmware) {
            // Aquí todavía no hay a quién hacer esperar: se arranca entero.
            Ok(Some(l)) => {
                g.fase = Fase::Leido(Ok(l));
                while matches!(avanzar(&mut equipo, etapas), Avance::Sigue) {}
            }
            Ok(None) => match g.leer_aparte(firmware) {
                Ok(()) => {
                    let espera = String::from("espera su microcódigo, en un paquete que todavía no se abrió");
                    etapas.resultado("motor gráfico", Ok(espera));
                }
                Err(f) => etapas.resultado("motor gráfico", Err(f)),
            },
            Err(f) => etapas.resultado("microcódigo", Err(f)),
        }
    }
    Some((equipo, video))
}

/// El aviso con que el módulo sigue con el arranque de los motores.
pub const AVISO_PASO: u32 = 1;
/// Cada cuánto se vuelve a mirar si se abrió el paquete del microcódigo.
const ESPERA_PAQUETE: Duracion = Duracion::desde_ms(500);
const PILA_LECTOR: usize = 256 << 10;

/// Los archivos y lo que se anota de ellos.
type Leido = (Vec<Microcodigo>, String);

/// Por dónde va el arranque de los motores.
enum Fase {
    /// Lo lee un hilo, que lo deja aquí y avisa.
    Leyendo(Arc<Mutex<Option<R<Leido>>>>),
    Leido(R<Leido>),
    Arrancando(Box<Conjunto>),
    /// Arrancaron o no se pudo: no se vuelve a intentar.
    Terminada,
}

/// Lo que dejó una parte del arranque.
pub enum Avance {
    /// Quedan más: hay que llamar otra vez.
    Sigue,
    /// Nada que hacer ahora.
    Nada,
    /// Fue la última. Un fallo no toca la imagen: lo que harían los motores
    /// sigue por el procesador.
    Termino(R<()>),
}

/// Lo que hace falta para encender los motores, y por dónde va.
pub struct General {
    generacion: Rc<generacion::General>,
    bases: Bases,
    avisos: Avisos,
    identidad: aparato::Identidad,
    /// En las tarjetas, lo que hace falta para encender las funciones de su
    /// procesador de energía.
    funciones: Option<R<Preparado>>,
    /// El ISP 4.1.1 está y no viene apagado de fábrica.
    con_isp: bool,
    fase: Fase,
    /// La máquina duerme: no se arranca nada.
    dormida: bool,
}

impl General {
    fn nuevo(regs: &Mmio, chip: &chips::Chip, identidad: &aparato::Identidad, tabla: &Tabla, avisos: &Avisos) -> R<(General, String)> {
        let perfil = Perfil::de(chip, identidad, tabla)?;
        let cinco = |bloque| {
            let mut v = [0; 5];
            v.iter_mut().zip(regs.bases(bloque)).for_each(|(a, b)| *a = *b);
            v
        };
        let general = General {
            generacion: Rc::new(generacion::General::nueva(perfil)?),
            bases: Bases { graficos: cinco(Bloque::Gc), memoria: cinco(Bloque::Mmhub), avisos: cinco(Bloque::Osssys) },
            avisos: avisos.duplicar().map_err(Falla::from)?,
            identidad: *identidad,
            funciones: None,
            con_isp: tabla.por_identificador(ISP, 0).is_some_and(|i| i.version == (4, 1, 1)) && !tabla.cosechado(ISP, 0),
            fase: Fase::Terminada,
            dormida: false,
        };
        Ok((general, perfil.texto()))
    }

    fn reservar(&self, regs: &Rc<Mmio>, gart: Rc<Gart>, memorias: &Memorias, microcodigo: &[Microcodigo]) -> R<Box<Conjunto>> {
        let compartidos: Rc<dyn Registros> = regs.clone();
        // Tras perder la corriente, el motor gráfico no contesta hasta el reparto.
        self.generacion.abrir_grafico(false);
        let funciones = self.funciones.clone();
        let conjunto = Conjunto::nuevo(compartidos, gart, self.generacion.clone(), self.bases, memorias, microcodigo, funciones)?;
        Ok(Box::new(conjunto))
    }

    /// Reserva y arranca los motores, enteros, sobre la GART ya encendida.
    pub fn motores(&self, regs: &Rc<Mmio>, gart: Rc<Gart>, memorias: &Memorias, microcodigo: &[Microcodigo]) -> R<Motores> {
        let conjunto = self.reservar(regs, gart, memorias, microcodigo)?;
        conjunto.arrancar(Some(memorias));
        Ok(Motores::General(conjunto))
    }

    /// Los motores que todavía arrancan: sus avisos también hay que recogerlos.
    pub fn arrancando(&self) -> Option<&Conjunto> {
        match &self.fase {
            Fase::Arrancando(c) => Some(c),
            _ => None,
        }
    }

    /// Un hilo deja aquí el microcódigo, y su aviso pudo no llegar.
    pub fn leyendo(&self) -> bool {
        matches!(self.fase, Fase::Leyendo(_))
    }

    /// Si la tarjeta se sabe reiniciar entera.
    pub fn se_reinicia(&self, regs: &dyn Registros, atom: &Atom) -> R<()> {
        tarjeta::se_reinicia(regs, &self.generacion.perfil, atom)
    }

    /// El buzón de la SMU por el que se da corriente al ISP4 de la cámara.
    /// `None`: este chip no tiene uno que se maneje.
    pub fn isp(&self) -> Option<Buzon> {
        let mp1 = self.generacion.perfil.mp1;
        (self.con_isp && matches!(mp1, (14, 0, 0 | 1 | 4 | 5))).then(|| buzon_de(mp1))
    }

    /// Pide otra llamada a `avanzar`.
    pub fn pedir_paso(&self) -> R<()> {
        Ok(self.avisos.avisar(AVISO_PASO, [0; 4])?)
    }

    /// Espera en un hilo a que se abra el paquete del microcódigo.
    fn leer_aparte(&mut self, firmware: &Firmware) -> R<()> {
        let caja = Arc::new(Mutex::new(None));
        let (suya, firmware, perfil) = (caja.clone(), firmware.clone(), self.generacion.perfil);
        let avisos = self.avisos.duplicar()?;
        let cuerpo = move || {
            // Sola aquí, la gráfica ya se soltó.
            while Arc::strong_count(&suya) > 1 {
                let leido = match leer_microcodigo(&perfil, &firmware) {
                    Ok(None) => {
                        nv::hilo::dormir(ESPERA_PAQUETE);
                        continue;
                    }
                    Ok(Some(l)) => Ok(l),
                    Err(f) => Err(f),
                };
                *suya.tomar() = Some(leido);
                if let Err(f) = avisos.avisar(AVISO_PASO, [0; 4]) {
                    nv::eprintln!("video: no se pudo avisar que ya hay microcódigo: {}", f);
                }
                break;
            }
            0
        };
        let nombre = format!("microcódigo {}", self.generacion.perfil.nombre);
        nv::hilo::crear(&nombre, PILA_LECTOR, Box::new(cuerpo)).map(drop).con("crear el hilo que lee el microcódigo")?;
        self.fase = Fase::Leyendo(caja);
        Ok(())
    }
}

/// El microcódigo del chip. `None`: el paquete que lo trae no se abrió.
fn leer_microcodigo(perfil: &Perfil, firmware: &Firmware) -> R<Option<Leido>> {
    let mut lista = Vec::new();
    let mut faltan = String::new();
    for pedido in microcodigo::archivos(perfil)? {
        let mut causas: Vec<String> = Vec::new();
        for archivo in &pedido.archivos {
            match firmware.leer_ya(&format!("amdgpu/{archivo}.bin")) {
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

/// Hace una parte del arranque de los motores, si toca.
pub fn avanzar(e: &mut Equipo, etapas: &mut Etapas) -> Avance {
    let Some(general) = e.general.as_mut().filter(|g| !g.dormida) else { return Avance::Nada };
    match core::mem::replace(&mut general.fase, Fase::Terminada) {
        Fase::Terminada => Avance::Nada,
        Fase::Leyendo(caja) => {
            let leido = caja.tomar().take();
            let Some(leido) = leido else {
                general.fase = Fase::Leyendo(caja);
                return Avance::Nada;
            };
            general.fase = Fase::Leido(leido);
            Avance::Sigue
        }
        Fase::Leido(leido) => match reservar(e, etapas, leido) {
            Some(c) => {
                if let Some(g) = e.general.as_mut() {
                    g.fase = Fase::Arrancando(c);
                }
                Avance::Sigue
            }
            None => Avance::Termino(Err(Falla::nueva("los motores no arrancaron (ver el informe)"))),
        },
        Fase::Arrancando(c) if c.avanzar(Some(&e.memorias)) => {
            general.fase = Fase::Arrancando(c);
            Avance::Sigue
        }
        Fase::Arrancando(c) => Avance::Termino(rematar(e, etapas, Motores::General(c))),
    }
}

/// La GART y la memoria de los motores.
fn reservar(e: &mut Equipo, etapas: &mut Etapas, leido: R<Leido>) -> Option<Box<Conjunto>> {
    let microcodigo = etapas.anotar("microcódigo", leido)?;
    let general = e.general.as_ref()?;
    // Ya está si la máquina se durmió con el arranque a medias.
    let gart = match e.memorias.gart() {
        Some(g) => g.reanudar().map(|()| g),
        None => {
            let dominio = aparato::habilitar_dma(&e.aparato).map(|d| (d, String::from("dominio de DMA propio")));
            let dominio = etapas.anotar("DMA y bus maestro", dominio)?;
            e.memorias.iniciar_gart_con(dominio, general.generacion.clone())
        }
    };
    let gart = gart.map(|g| (g, String::from("memoria del sistema al alcance de la gráfica")));
    let gart = etapas.anotar("GART", gart)?;
    e.microcodigo = microcodigo;
    preparar_energia(e);
    let general = e.general.as_ref()?;
    let conjunto = general.reservar(&e.regs, gart, &e.memorias, &e.microcodigo);
    etapas.anotar("motor gráfico", conjunto.map(|c| (c, String::from("memoria reservada; sus etapas siguen"))))
}

/// En una tarjeta, lee del BIOS y del microcódigo la tabla de potencia y lo que
/// su procesador de energía puede encender.
fn preparar_energia(e: &mut Equipo) {
    let Some(general) = e.general.as_mut() else { return };
    let p = general.generacion.perfil;
    if p.integrada || general.funciones.is_some() {
        return;
    }
    let protegida = descubrimiento::memoria_de_video(&e.regs).is_ok_and(|v| encendido::tablas_protegidas(&e.regs, v));
    let funciones = encendido::preparar(encendido::Placa {
        mp1: p.mp1,
        gc: p.gc,
        identidad: &general.identidad,
        // RCC_DEV0_EPF0_STRAP0, ATI_REV_ID.
        revision_chip: e.regs.leer(Bloque::Nbif, 2, 0) >> 24 & 0xf,
        atom: e.atom.as_mut(),
        regs: &*e.regs,
        microcodigo: e.microcodigo.iter().find(|m| m.nombre == "smc").map(|m| m.datos.as_slice()),
        protegida,
    });
    general.funciones = Some(funciones);
}

/// Con los motores ya arrancados, lo que trabaja con ellos.
fn rematar(e: &mut Equipo, etapas: &mut Etapas, motores: Motores) -> R<()> {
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
    // En una tarjeta, su procesador de energía puede contestar recién ahora.
    if let Some(energia) = e.energia.as_mut() {
        if let Some(r) = energia.reconectar(&*e.regs, &e.memorias) {
            etapas.resultado("procesador de energía, medidas", r);
        }
    }
    if malas == 0 { Ok(()) } else { Err(Falla::nueva(format!("{malas} etapas de los motores fallaron (ver el informe)"))) }
}

/// Reinicia la tarjeta entera con sus motores ya suspendidos y los pone a arrancar
/// otra vez, por partes. La GART vuelve a la tabla `copia`. Lo que hubiera en la
/// memoria de video se perdió, y la pantalla hay que tomarla de nuevo.
pub fn reiniciar_tarjeta(e: &mut Equipo, copia: Option<&[u8]>) -> R<String> {
    let (Some(g), Some(atom)) = (e.general.as_mut(), e.atom.as_mut()) else {
        return Err(Falla::nueva("no soportado: reiniciar esta gráfica"));
    };
    // El núcleo la revoca con el reinicio.
    e.interrupcion = None;
    let hecho = tarjeta::reiniciar(&*e.regs, &e.aparato, &g.generacion.perfil, atom)?;
    let interrupcion = g.avisos.clave(AVISO_INTERRUPCION).map_err(Falla::from);
    e.interrupcion = Some(interrupcion.and_then(|clave| aparato::interrupcion(&e.aparato, g.avisos.puerto(), clave))?);
    if let Some(copia) = copia {
        e.memorias.reponer_gart(copia)?;
    }
    if let Some(m) = e.motores.as_ref().and_then(Motores::general) {
        m.olvidar();
    }
    e.dibujo = None;
    e.motores = None;
    e.aceleracion = Some(Aceleracion::nueva(&SinMotores, &e.memorias)?);
    let leido = (core::mem::take(&mut e.microcodigo), String::from("el que ya se había leído"));
    g.fase = Fase::Leido(Ok(leido));
    g.pedir_paso()?;
    Ok(hecho)
}

/// Antes de dormir: lo que estuviera a medias se detiene y al despertar empieza
/// otra vez.
pub fn dormir(e: &mut Equipo) {
    let Some(g) = e.general.as_mut() else { return };
    g.dormida = true;
    if matches!(g.fase, Fase::Arrancando(_)) {
        let leido = (core::mem::take(&mut e.microcodigo), String::from("el que ya se había leído"));
        // Al soltarlo devuelve al PSP lo suyo.
        g.fase = Fase::Leido(Ok(leido));
    }
}

/// Al despertar: sigue con lo que `dormir` dejó pendiente.
pub fn despertar(e: &mut Equipo) -> R<()> {
    let Some(g) = e.general.as_mut() else { return Ok(()) };
    g.dormida = false;
    if matches!(g.fase, Fase::Terminada) { Ok(()) } else { g.pedir_paso() }
}
