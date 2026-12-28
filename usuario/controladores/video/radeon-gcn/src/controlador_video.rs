//! Lo que ve el servicio `video`: arranca la gráfica sin cambiar lo que se ve,
//! lleva la cuenta de los búferes y traduce cada pedido a las partes del módulo.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca::interfaz::Paquete;
use biblioteca::{Aparato, Memoria};
use controlador::familias::Comun;
use controlador::familias::video::cuadro::{Cuadro, Filtro, Mezcla, Rectangulo};
use controlador::familias::video::*;
use controlador::modulo::Diario;
use controlador::pci::{Vectores, dma};
use controlador::{Causa, Con, Contexto, Fallo, Firmware, espera};
use pantalla::canal_aux;
use pantalla::ddc::{Datos, Tramo};
use pantalla::edid::Edid;
use pantalla::enlace::Capacidades as CapacidadesDp;

use crate::audio;
use crate::bios;
use crate::chip::{Chip, Dce, Familia};
use crate::clientes::Clientes;
use crate::color::Color;
use crate::concentrador;
use crate::eleccion::{self, Destino};
use crate::copias::Tarea;
use crate::dibujo::{Servicio, Trazado};
use crate::energia;
use crate::pm4;
use crate::ih::Ih;
use crate::memoria::{Almacen, Bloque, Gmc};
use crate::mmio::Mmio;
use crate::modo;
use crate::motores::{Cola, Motores};
use crate::ordenes::{Ordenes, modo_senal};
use crate::pantallas::{Activa, Cursor, Pantallas, Placa, mismos_tiempos, no_hay, tipo_de_senal};
use crate::planos;
use crate::pll::{self, EnUso};
use crate::reg;
use crate::reinicio;
use crate::salidas;
use crate::tablas::{self, Relojes};
use crate::video::{self, decodificador};

/// `BIOS_SCRATCH_7`: el BIOS marca aquí que la gráfica ya está en marcha.
const BIOS_SCRATCH_7: u32 = 0x05d0;
const EN_MARCHA: u32 = 1 << 9;
/// Las revisiones con que el identificador 67FF es un Polaris 10.
const REVISIONES_67FF_POLARIS10: [u64; 4] = [0xe3, 0xe7, 0xf3, 0xf7];
/// DPCD: lista de funciones del receptor (DP 1.3).
const DPCD_FUNCIONES: u32 = 0x2210;
const LADO_MAXIMO: u32 = 16384;

struct Bufer {
    bloque: Bloque,
    forma: Option<Forma>,
    paso: u32,
    /// En cuántos mapas de programas está.
    usos: u32,
}

/// Lo que un cambio le hace a una salida.
struct Paso {
    salida: usize,
    /// `None`: queda apagada.
    destino: Option<Activa>,
    /// Hay que encenderla de nuevo.
    modo: bool,
}

/// Cuántas vallas de operaciones 2D se recuerdan.
const VALLAS_RECORDADAS: usize = 64;

struct Radeon {
    chip: Chip,
    aparato: Aparato,
    mmio: Rc<Mmio>,
    gmc: Gmc,
    pantallas: Pantallas,
    /// Lo que dejó el firmware en cada salida que encendió.
    de_firmware: Vec<(usize, Activa)>,
    firmware: Firmware,
    diario: Diario,
    origen_del_bios: String,
    bufers: BTreeMap<u32, Bufer>,
    /// Destruidos que todavía tiene mapeados algún programa.
    huerfanos: BTreeMap<u32, Bufer>,
    siguiente_bufer: u32,
    clientes: Clientes,
    ih: Option<Ih>,
    vectores: Option<Vectores>,
    motores: Motores,
    pendientes: Vec<Suceso>,
    /// Sube cada vez que se reinicia el motor de copias o el gráfico: las
    /// vallas de antes ya no dicen nada.
    epoca: u64,
    /// El dibujo del propio módulo: mezclar, escalar y convertir.
    servicio: Option<Servicio>,
    /// Las últimas operaciones 2D: su número de valla, la cola y la tanda.
    vallas: VecDeque<(u32, Cola, u32)>,
    ultima_valla: u32,
    /// En cada cola, la tanda que no avanza y desde cuándo (ns).
    atascada: [Option<(u32, i64)>; Cola::CUANTAS],
    /// Cuándo se miraron por última vez los concentradores DisplayPort.
    concentradores_mirados: i64,
    ausente: bool,
    /// La tabla del GART guardada al dormir.
    dormida: Option<Vec<u8>>,
    /// Decodificación y codificación de video comprimido.
    video: video::Video,
    /// Relojes, ventilador, enlace y compuertas.
    energia: energia::Energia,
}

/// Lo que el video usa del resto del módulo.
fn medio<'a>(gmc: &'a mut Gmc, firmware: &'a Firmware, placa: &'a Placa) -> video::Medio<'a> {
    video::Medio { gmc, firmware, ordenes: &placa.ordenes, referencia_khz: placa.relojes.referencia_khz }
}

// SEGURIDAD: lo que no es `Send` son el `Rc` de los registros y las celdas, y
// todos viven dentro de esta estructura: pasan juntos de un hilo a otro. El
// servicio llama al controlador desde un solo hilo a la vez.
unsafe impl Send for Radeon {}

/// Si el firmware de la máquina (o el BIOS de la tarjeta) ya arrancó la gráfica.
fn publicada(mmio: &Mmio, chip: Chip) -> bool {
    if chip.familia() == Familia::Si {
        let megas = mmio.leer(reg::CONFIG_MEMSIZE);
        megas != 0 && megas != u32::MAX
    } else {
        mmio.leer(BIOS_SCRATCH_7) & EN_MARCHA != 0
    }
}

/// La memoria que están mostrando las tuberías, para no reservar encima.
fn a_la_vista(mmio: &Mmio, chip: Chip) -> Vec<(u64, u64)> {
    let Some(dce) = chip.dce() else { return Vec::new() };
    let mut rangos = Vec::new();
    for crtc in 0..chip.tuberias() as u8 {
        if !modo::encendida(mmio, dce, crtc) {
            continue;
        }
        let b = modo::base_crtc(dce, crtc);
        let direccion = u64::from(mmio.leer(b + reg::GRPH_PRIMARY_SURFACE_ADDRESS_HIGH)) << 32
            | u64::from(mmio.leer(b + reg::GRPH_PRIMARY_SURFACE_ADDRESS) & !0xff);
        let paso = u64::from(mmio.leer(b + reg::GRPH_PITCH) & 0x7fff) * 4;
        let alto = modo::leer_tiempos(mmio, dce, crtc).map_or(4096, |m| u64::from(m.alto));
        rangos.push((direccion, paso * alto));
    }
    rangos
}

pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, firmware, mut diario, recursos, dato, .. } = contexto;
    let aparato = aparato.pci()?;
    let mut chip = Chip::de_numero(dato)
        .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("la regla dio el número de chip {dato}, que no existe")))?;
    let identificador = aparato.config_leer(2, 2).con("AparatoConfigLeer(identificador)")?;
    let revision = aparato.config_leer(8, 1).con("AparatoConfigLeer(revisión)")?;
    if chip == Chip::Polaris11 && identificador == 0x67ff && REVISIONES_67FF_POLARIS10.contains(&revision) {
        chip = Chip::Polaris10;
    }
    let recurso = recursos.iter().find(|(n, _)| n == "memoria-fisica").map(|(_, r)| r);
    let mmio = Rc::new(Mmio::abrir(&aparato, chip)?);
    let en_marcha = publicada(&mmio, chip);
    let ocupado = if en_marcha { a_la_vista(&mmio, chip) } else { Vec::new() };
    // Sin la gráfica en marcha no se sabe cuánta memoria tiene.
    let gmc = if en_marcha { Some(Gmc::abrir(&aparato, mmio.clone(), &ocupado)?) } else { None };
    let bios = bios::leer(&aparato, &mmio, gmc.as_ref(), chip, recurso)?;
    let origen_del_bios = bios.origen;
    diario.anotar(format!("{}; BIOS de video: {origen_del_bios}", chip.nombre()));
    let mut ordenes = Ordenes::nuevas(bios.atom);
    if !en_marcha {
        ordenes.poner_en_marcha(&mmio).con("ASIC_Init")?;
        diario.anotar("la gráfica estaba sin arrancar: ASIC_Init del BIOS");
    }
    let mut gmc = match gmc {
        Some(g) => g,
        None => Gmc::abrir(&aparato, mmio.clone(), &[])?,
    };
    if let Err(f) = gmc.cargar_microcodigo(&firmware, chip) {
        diario.avisar(format!("microcódigo del controlador de memoria: {f}"));
    }
    if chip.familia() == Familia::Si {
        gmc.gart_al_principio();
    }
    gmc.encender(true)?;
    diario.anotar(format!("memoria de video: {} MiB, {} a la vista", gmc.video >> 20, gmc.visible >> 20));

    let mut relojes: Relojes = match tablas::relojes(ordenes.atom()) {
        Ok(r) => r,
        // Sin pantalla solo sirven para las medidas.
        Err(_) if chip.dce().is_none() => Relojes::default(),
        Err(f) => return Err(f),
    };
    let lineas = match tablas::lineas_i2c(ordenes.atom()) {
        Ok(l) => l,
        Err(f) => {
            diario.avisar(format!("líneas I²C de la placa: {f}"));
            Vec::new()
        }
    };
    let (energia, avisos_de_energia) =
        energia::Energia::abrir(chip, &mmio, &mut ordenes, &aparato, relojes.motor_khz, &firmware);
    for a in avisos_de_energia {
        diario.avisar(a);
    }
    // Las marcas de agua cuentan con el reloj del motor más bajo que la energía
    // puede llegar a poner.
    if let Some(minimo) = energia.reloj_minimo_del_motor() {
        relojes.motor_khz = relojes.motor_khz.min(minimo);
    }
    let placa = Placa {
        chip,
        dce: chip.dce().unwrap_or(Dce::V6),
        mmio: mmio.clone(),
        ordenes: RefCell::new(ordenes),
        relojes,
        lineas,
    };
    if !en_marcha && chip.dce().is_some() {
        // Sin la pata de enchufe: aquí solo importan los transmisores.
        let caminos = tablas::caminos(placa.ordenes.borrow().atom(), 0)?;
        for camino in &caminos {
            if let Err(f) = placa.consola().iniciar_transmisor(camino) {
                diario.avisar(format!("arrancar un transmisor: {f}"));
            }
        }
    }
    let mut avisados = Vec::new();
    let pantallas = Pantallas::abrir(placa, &mut avisados)?;
    for a in avisados {
        diario.avisar(a);
    }
    let de_firmware =
        pantallas.salidas.iter().enumerate().filter_map(|(i, s)| s.activa.clone().map(|a| (i, a))).collect();

    let servicio = match Servicio::nuevo(&mut gmc, chip) {
        Ok(s) => Some(s),
        Err(f) => {
            diario.avisar(format!("sin dibujo: {f}"));
            None
        }
    };
    let mut clientes = Clientes::nuevos(chip, servicio.as_ref().and_then(Servicio::bus_de_incluidos));
    clientes.reponer(&mut gmc)?;

    let interrupciones = (|| -> Result<(Ih, Vectores), Fallo> {
        let vectores = Vectores::pedir(&aparato, &avisos, 0, 1, 1)?;
        let mut ih = Ih::nuevo(&mut gmc, chip.familia())?;
        ih.encender(&mmio, gmc.perdida_bus(), !vectores.es_linea())?;
        Ok((ih, vectores))
    })();
    let (ih, vectores) = match interrupciones {
        Ok((ih, v)) => {
            diario.anotar(format!("interrupciones por {}", v.nombre()));
            (Some(ih), Some(v))
        }
        Err(f) => {
            diario.avisar(format!("sin interrupciones, se sondea: {f}"));
            (None, None)
        }
    };
    // Cuántos bloques gráficos hay; los chips anteriores a Polaris no lo
    // necesitan.
    let bloques = tablas::bloques_graficos(pantallas.placa.ordenes.borrow().atom()).ok();
    let (mut motores, avisos_de_motores) =
        Motores::nuevos(&mut gmc, &firmware, chip, identificador as u32, revision as u32, bloques);
    for texto in avisos_de_motores.into_iter().chain(motores.encender(&gmc)) {
        diario.anotar(texto);
    }
    if let Some(c) = &motores.copias {
        diario.anotar(format!("copias por {}", c.nombre()));
    }
    if motores.hay(Cola::Grafica) {
        diario.anotar(String::from("cola gráfica encendida"));
    }
    if motores.hay(Cola::Computo) {
        diario.anotar(String::from("cola de cómputo encendida"));
    }

    Ok(Box::new(Radeon {
        chip,
        aparato,
        mmio,
        gmc,
        pantallas,
        de_firmware,
        firmware,
        diario,
        origen_del_bios,
        bufers: BTreeMap::new(),
        huerfanos: BTreeMap::new(),
        siguiente_bufer: 1,
        clientes,
        ih,
        vectores,
        motores,
        pendientes: Vec::new(),
        epoca: 0,
        servicio,
        vallas: VecDeque::new(),
        ultima_valla: 0,
        atascada: [None; Cola::CUANTAS],
        concentradores_mirados: 0,
        ausente: false,
        dormida: None,
        video: video::Video::nuevo(chip),
        energia,
    }))
}

fn argumento(texto: impl Into<String>) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

impl Radeon {
    fn indice(&self, conector: u32) -> Result<usize, Fallo> {
        let i = (conector as usize).wrapping_sub(1);
        // La rama que se fue solo se puede nombrar para apagarla.
        let existe = self
            .pantallas
            .salidas
            .get(i)
            .is_some_and(|s| s.activa.is_some() || s.rama.as_ref().is_none_or(|r| !r.retirada));
        if existe {
            Ok(i)
        } else {
            Err(argumento(format!("no hay un conector {conector}")))
        }
    }

    fn activa(&self, i: usize) -> Result<&Activa, Fallo> {
        self.pantallas
            .salidas
            .get(i)
            .and_then(|s| s.activa.as_ref())
            .ok_or_else(|| argumento(format!("el conector {} no está encendido", i + 1)))
    }

    fn bufer(&self, id: u32) -> Result<&Bufer, Fallo> {
        self.bufers.get(&id).ok_or_else(|| argumento(format!("no existe el búfer {id}")))
    }

    /// Un búfer que la pantalla puede leer.
    fn superficie(&self, id: u32) -> Result<Superficie, Fallo> {
        let b = self.bufer(id)?;
        let Almacen::Video { .. } = b.bloque.almacen else {
            return Err(argumento(format!("el búfer {id} está en memoria del sistema: la pantalla no lo lee")));
        };
        let Some(forma) = b.forma else {
            return Err(argumento(format!("el búfer {id} no tiene forma de imagen")));
        };
        let formato =
            forma.formato.pixel().ok_or_else(|| Fallo::no_soportado("mostrar ese formato de píxel"))?;
        let s = Superficie { direccion: b.bloque.direccion, ancho: forma.ancho, alto: forma.alto, paso: b.paso, formato };
        planos::comprobar_superficie(&s)?;
        Ok(s)
    }

    // --- Planear un cambio ----------------------------------------------------------------

    fn senal_para(&mut self, i: usize, monitor: Option<&[u8]>) -> Result<u8, Fallo> {
        let camino = self.pantallas.salidas[i].camino.clone();
        if self.pantallas.salidas[i].rama.is_some() {
            return Ok(modo_senal::DP);
        }
        if modo::analogica(&camino) {
            return Ok(modo_senal::CRT);
        }
        let bytes = match monitor {
            Some(b) => Some(b.to_vec()),
            None => self.pantallas.edid_guardado(i).ok(),
        };
        let hdmi = bytes.and_then(|b| Edid::leer(&b).ok()).is_some_and(|e| e.es_hdmi());
        let displayport = self.pantallas.placa.enlazado(&camino).es_displayport();
        Ok(self.pantallas.placa.consola().senal(&camino, displayport, hdmi))
    }

    /// Que el modo sea coherente y lo declare el monitor (o sea el del
    /// firmware).
    fn validar_modo(&mut self, i: usize, m: &Modo, edid: Option<&Edid>) -> Result<(), Fallo> {
        let en_orden = |visible: u32, inicio: u32, fin: u32, total: u32| {
            visible > 0 && visible <= inicio && inicio <= fin && fin <= total && total <= LADO_MAXIMO
        };
        if m.reloj_khz == 0
            || !en_orden(m.ancho, m.h_sinc_inicio, m.h_sinc_fin, m.h_total)
            || !en_orden(m.alto, m.v_sinc_inicio, m.v_sinc_fin, m.v_total)
        {
            return Err(argumento(format!("el modo {m:?} no es coherente")));
        }
        if self.del_firmware(i, m) {
            return Ok(());
        }
        let camino = self.pantallas.salidas[i].camino.clone();
        let mut declarado = edid.is_some_and(|e| {
            e.modos().iter().chain(&e.modos_420()).any(|d| mismos_tiempos(d, m))
        });
        if camino.tipo == TipoConector::Lvds {
            let panel = tablas::modo_del_panel(self.pantallas.placa.ordenes.borrow().atom());
            declarado |= panel.is_some_and(|p| mismos_tiempos(&p, m));
        }
        if !declarado {
            return Err(argumento(format!("el monitor no declara el modo {}×{} a {} kHz", m.ancho, m.alto, m.reloj_khz)));
        }
        if m.entrelazado && self.pantallas.salidas[i].panel() {
            return Err(Fallo::no_soportado("un modo entrelazado en un panel"));
        }
        let pantalla_khz = self.pantallas.placa.relojes.pantalla_khz;
        if pantalla_khz != 0 && m.reloj_khz > pantalla_khz {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!("{} kHz pasa del reloj del bloque de pantalla ({pantalla_khz} kHz)", m.reloj_khz),
            ));
        }
        Ok(())
    }

    fn del_firmware(&self, i: usize, m: &Modo) -> bool {
        self.de_firmware.iter().any(|(n, a)| *n == i && mismos_tiempos(&a.modo, m))
    }

    /// Con qué color se enciende lo que pide `e` en la salida `i`.
    fn elegir_color(&mut self, i: usize, e: &Encender, senal: u8, edid: Option<&Edid>) -> Result<Color, Fallo> {
        // El modo del firmware pedido sin nada especial va como estaba.
        let corriente = matches!(e.bits, 0 | 8)
            && e.hdr.is_none()
            && matches!(e.codificacion, Codificacion::Automatica | Codificacion::Rgb)
            && e.colorimetria == Colorimetria::Normal;
        if corriente && self.del_firmware(i, &e.modo) {
            return Ok(Color::default());
        }
        let camino = self.pantallas.salidas[i].camino.clone();
        let padre = self.pantallas.salidas[i].rama.as_ref().map(|r| r.padre);
        let dp = if let Some(padre) = padre {
            // El enlace es el del concentrador; la colorimetría por VSC no se
            // pide a través de él.
            let red = self.pantallas.salidas.get(padre).and_then(|s| s.red.as_ref());
            let red = red.ok_or_else(|| Fallo::ausente("el concentrador DisplayPort"))?;
            Some((red.caps.clone(), false))
        } else if senal == modo_senal::DP {
            let edp = camino.tipo == TipoConector::Edp;
            let enlazado = self.pantallas.placa.enlazado(&camino);
            let mut aux = enlazado.aux().ok_or_else(|| Fallo::protocolo("el conector no tiene canal AUX"))?;
            let capacidades = CapacidadesDp::leer(&mut aux, edp).con("lectura del DPCD")?;
            // Bit 3 de la lista de funciones: lee la colorimetría del VSC.
            let vsc = canal_aux::leer_uno(&mut aux, DPCD_FUNCIONES).is_ok_and(|v| v & 1 << 3 != 0);
            Some((capacidades, vsc))
        } else {
            None
        };
        let destino = Destino { senal, camino: &camino, edid, dce: self.pantallas.placa.dce, dp };
        eleccion::color(&destino, &e.modo, e)
    }

    /// El estado al que un cambio lleva su salida.
    fn planear_uno(&mut self, c: &CambioPantalla, i: usize, ocupadas: &mut Vec<u8>) -> Result<Paso, Fallo> {
        let actual = self.pantallas.salidas[i].activa.clone();
        let mut enciende = false;
        let mut destino = match &c.senal {
            Some(Senal::Apagar) => {
                if actual.is_none() {
                    return Err(argumento(format!("el conector {} ya está apagado", c.conector)));
                }
                if !c.planos.is_empty() || c.cursor.is_some() || c.gama.is_some() || c.variable == Some(true) {
                    return Err(argumento("una pantalla que se apaga no cambia nada más"));
                }
                return Ok(Paso { salida: i, destino: None, modo: false });
            }
            Some(Senal::Encender(e)) => {
                enciende = true;
                let salida = &self.pantallas.salidas[i];
                if salida.red.is_some() {
                    return Err(argumento(format!(
                        "el conector {} tiene un concentrador: se encienden sus ramas",
                        c.conector
                    )));
                }
                if salida.rama.as_ref().is_some_and(|r| !r.presente || r.retirada) {
                    return Err(Fallo::ausente("el monitor del concentrador"));
                }
                let senal = self.senal_para(i, e.monitor.as_deref())?;
                let bytes = match &e.monitor {
                    Some(b) => Some(b.clone()),
                    None => self.pantallas.edid_guardado(i).ok(),
                };
                let edid = bytes.and_then(|b| Edid::leer(&b).ok());
                self.validar_modo(i, &e.modo, edid.as_ref())?;
                let color = self.elegir_color(i, e, senal, edid.as_ref())?;
                let crtc = match &actual {
                    Some(a) => a.crtc,
                    None => {
                        let crtc = self
                            .pantallas
                            .tuberia_libre(ocupadas)
                            .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, "no quedan tuberías libres"))?;
                        ocupadas.push(crtc);
                        crtc
                    }
                };
                let mut d = Activa::nueva(crtc, e.modo, senal);
                d.color = color;
                if let Some(a) = &actual {
                    d.superficie = a.superficie;
                    d.imagen = a.imagen;
                    d.origen = a.origen;
                    d.cursor = a.cursor;
                    d.posicion = a.posicion;
                    d.gama = a.gama.clone();
                    d.avisar = a.avisar;
                    d.variable = a.variable;
                }
                d
            }
            None => actual.clone().ok_or_else(|| argumento(format!("el conector {} no está encendido", c.conector)))?,
        };

        for p in &c.planos {
            match (p.plano, &p.estado) {
                (ClasePlano::Primario, Some(e)) => {
                    if e.giro != Giro::Ninguno || e.alfa != 255 {
                        return Err(Fallo::no_soportado("girar o transparentar el plano principal"));
                    }
                    let s = self.superficie(e.bufer)?;
                    let entera = EnPantalla { x: 0, y: 0, ancho: destino.modo.ancho, alto: destino.modo.alto };
                    if e.destino.is_some_and(|d| d != entera)
                        || e.origen.is_some_and(|z| z.ancho != destino.modo.ancho || z.alto != destino.modo.alto)
                    {
                        return Err(Fallo::no_soportado("escalar o mover el plano principal"));
                    }
                    destino.superficie = Some(s);
                    destino.imagen = Some(e.bufer);
                    destino.origen = e.origen.map_or((0, 0), |z| (z.x, z.y));
                }
                (ClasePlano::Primario, None) => {
                    return Err(Fallo::no_soportado("quitar el plano principal sin apagar la pantalla"));
                }
                (ClasePlano::Superpuesto(_), None) => {}
                (ClasePlano::Superpuesto(_), Some(_)) => return Err(Fallo::no_soportado("los planos superpuestos")),
            }
        }
        if let Some(cursor) = &c.cursor {
            destino.cursor = match cursor {
                Some(f) => {
                    self.revisar_cursor(f.bufer)?;
                    Some(Cursor { bufer: f.bufer, punta: f.punta })
                }
                None => None,
            };
        }
        if let Some(gama) = &c.gama {
            if let Some(g) = gama {
                if g.rojo.len() < 2 || g.verde.len() != g.rojo.len() || g.azul.len() != g.rojo.len() {
                    return Err(argumento("la gama pide tres curvas del mismo largo, de dos entradas o más"));
                }
            }
            destino.gama = gama.clone();
        }
        if c.matriz.as_ref().is_some_and(Option::is_some) {
            return Err(Fallo::no_soportado("la matriz de color"));
        }
        match c.variable {
            Some(true) => destino.variable = Some(self.minimo_variable(i, destino.senal)?),
            Some(false) => destino.variable = None,
            None => {}
        }

        let Some(s) = destino.superficie else {
            return Err(argumento("encender una pantalla pide qué mostrar en el plano principal"));
        };
        let cabe = |desde: u32, largo: u32, lado: u32| desde.checked_add(largo).is_some_and(|f| f <= lado);
        if !cabe(destino.origen.0, destino.modo.ancho, s.ancho) || !cabe(destino.origen.1, destino.modo.alto, s.alto) {
            return Err(argumento(format!(
                "la imagen de {}×{} no cubre el modo {}×{}",
                s.ancho, s.alto, destino.modo.ancho, destino.modo.alto
            )));
        }
        // La que dejó el firmware escalando hay que encenderla de nuevo.
        let escalada = actual.as_ref().is_some_and(|a| {
            a.heredada && a.superficie.is_none_or(|s| (s.ancho, s.alto) != (a.modo.ancho, a.modo.alto))
        });
        let modo = enciende
            && actual.as_ref().is_none_or(|a| {
                escalada
                    || a.senal != destino.senal
                    || a.color != destino.color
                    || !mismos_tiempos(&a.modo, &destino.modo)
            });
        // Sin encender de nuevo, sigue el modo que ya anda.
        if !modo {
            if let Some(a) = &actual {
                destino.modo = a.modo;
            }
        }
        Ok(Paso { salida: i, destino: Some(destino), modo })
    }

    /// Todos los pasos de un cambio, con lo que hay que comprobar entre ellos.
    fn planear(&mut self, cambios: &[CambioPantalla]) -> Result<Vec<Paso>, Fallo> {
        if self.chip.dce().is_none() {
            return Err(Fallo::no_soportado("este chip no tiene salidas de video"));
        }
        let mut ocupadas: Vec<u8> =
            self.pantallas.salidas.iter().filter_map(|s| s.activa.as_ref().map(|a| a.crtc)).collect();
        for c in cambios {
            if matches!(c.senal, Some(Senal::Apagar)) {
                let i = self.indice(c.conector)?;
                if let Some(a) = &self.pantallas.salidas[i].activa {
                    ocupadas.retain(|&x| x != a.crtc);
                }
            }
        }
        let mut pasos: Vec<Paso> = Vec::new();
        for c in cambios {
            let i = self.indice(c.conector)?;
            if pasos.iter().any(|p| p.salida == i) {
                return Err(argumento(format!("el conector {} aparece dos veces", c.conector)));
            }
            let paso = self.planear_uno(c, i, &mut ocupadas)?;
            pasos.push(paso);
        }
        // No se sabe qué PLL usa lo del firmware: antes de repartirlos, lo que
        // quede del firmware se enciende también por este módulo.
        if pasos.iter().any(|p| p.modo) {
            for (i, s) in self.pantallas.salidas.iter().enumerate() {
                if pasos.iter().any(|p| p.salida == i) {
                    continue;
                }
                if let Some(a) = s.activa.as_ref().filter(|a| a.heredada) {
                    pasos.push(Paso { salida: i, destino: Some(a.clone()), modo: true });
                }
            }
        }
        self.comprobar_conjunto(&pasos)?;
        Ok(pasos)
    }

    /// Que las salidas que quedarían encendidas puedan andar a la vez.
    fn comprobar_conjunto(&self, pasos: &[Paso]) -> Result<(), Fallo> {
        let quedan: Vec<(usize, &Activa, bool)> = (0..self.pantallas.salidas.len())
            .filter_map(|i| match pasos.iter().find(|p| p.salida == i) {
                Some(p) => p.destino.as_ref().map(|a| (i, a, p.modo)),
                None => self.pantallas.salidas[i].activa.as_ref().map(|a| (i, a, false)),
            })
            .collect();
        let mut en_uso: Vec<EnUso> = quedan
            .iter()
            .filter(|(_, _, modo)| !modo)
            .map(|(_, a, _)| EnUso { pll: a.pll, dp: a.senal == modo_senal::DP, reloj_khz: a.modo.reloj_khz })
            .collect();
        for (n, &(i, a, modo)) in quedan.iter().enumerate() {
            let camino = &self.pantallas.salidas[i].camino;
            let padre = |k: usize| self.pantallas.salidas[k].rama.as_ref().map(|r| r.padre);
            let choca = quedan.iter().skip(n + 1).any(|&(j, b, _)| {
                let otro = &self.pantallas.salidas[j].camino;
                // Las ramas de un mismo concentrador van por el mismo transmisor.
                let hermanas = padre(i).is_some() && padre(i) == padre(j);
                let mismo = (otro.codificador, otro.enlace_b) == (camino.codificador, camino.enlace_b);
                a.crtc == b.crtc || mismo && !hermanas
            });
            if choca {
                return Err(Fallo::nuevo(
                    Causa::NoSoportado,
                    format!("el conector {} comparte transmisor o tubería con otro encendido", i + 1),
                ));
            }
            if modo {
                let dp = a.senal == modo_senal::DP;
                let placa = &self.pantallas.placa;
                let pll = pll::elegir(
                    placa.chip,
                    placa.dce,
                    dp,
                    a.modo.reloj_khz,
                    camino.codificador,
                    camino.enlace_b,
                    &placa.relojes,
                    &en_uso,
                )
                .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, "no quedan PLL para tantas frecuencias distintas"))?;
                en_uso.push(EnUso { pll, dp, reloj_khz: a.modo.reloj_khz });
            }
        }
        self.comprobar_concentradores(&quedan)
    }

    /// Que las ramas que quedarían quepan en el enlace de su concentrador y que
    /// ningún flujo ocupe el codificador de una salida que se enciende.
    fn comprobar_concentradores(&self, quedan: &[(usize, &Activa, bool)]) -> Result<(), Fallo> {
        let mut pedidas: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
        for &(i, a, _) in quedan {
            if let Some((padre, ranuras)) = self.pantallas.ranuras_de_rama(i, a)? {
                pedidas.entry(padre).or_default().push(ranuras);
            }
        }
        for ranuras in pedidas.values() {
            concentrador::caben(ranuras)?;
        }
        for &(i, _, modo) in quedan {
            let salida = &self.pantallas.salidas[i];
            if !modo || salida.rama.is_some() {
                continue;
            }
            let Some(propio) = modo::dig_de(&salida.camino) else { continue };
            let tomado = self.pantallas.salidas.iter().filter_map(|s| s.red.as_ref()).any(|c| {
                c.codificadores().any(|(n, dig)| dig == propio && quedan.iter().any(|q| q.0 == n))
            });
            if tomado {
                return Err(Fallo::nuevo(
                    Causa::NoSoportado,
                    format!("el codificador del conector {} lo está usando un concentrador", i + 1),
                ));
            }
        }
        Ok(())
    }

    fn minimo_variable(&mut self, i: usize, senal: u8) -> Result<u32, Fallo> {
        if self.pantallas.salidas[i].rama.is_some() {
            return Err(Fallo::no_soportado("frecuencia variable a través de un concentrador"));
        }
        if senal != modo_senal::DP || self.pantallas.placa.dce < Dce::V8 {
            return Err(Fallo::no_soportado("frecuencia variable fuera de DisplayPort o en Southern Islands"));
        }
        let bytes = self.pantallas.edid_guardado(i)?;
        let edid = Edid::leer(&bytes).map_err(Fallo::from)?;
        let rangos = edid.rangos.ok_or_else(|| Fallo::no_soportado("el monitor no dice entre qué frecuencias va"))?;
        if rangos.v_maximo_hz <= rangos.v_minimo_hz + 10 {
            return Err(Fallo::no_soportado("el monitor admite muy poco margen de frecuencia"));
        }
        let camino = self.pantallas.salidas[i].camino.clone();
        let enlazado = self.pantallas.placa.enlazado(&camino);
        let mut aux = enlazado.aux().ok_or_else(|| Fallo::protocolo("el conector no tiene canal AUX"))?;
        if !CapacidadesDp::leer(&mut aux, camino.tipo == TipoConector::Edp).con("lectura del DPCD")?.variable {
            return Err(Fallo::no_soportado("el monitor no anuncia frecuencia variable"));
        }
        Ok(rangos.v_minimo_hz)
    }

    // --- Puntero --------------------------------------------------------------------------

    fn revisar_cursor(&self, bufer: u32) -> Result<(), Fallo> {
        let lado = planos::lado_cursor(self.pantallas.placa.dce);
        let b = self.bufer(bufer)?;
        match (b.forma, &b.bloque.almacen) {
            (Some(f), Almacen::Video { .. })
                if f.formato == Formato::Argb8888 && f.ancho <= lado && f.alto <= lado =>
            {
                Ok(())
            }
            _ => Err(argumento(format!("el puntero es ARGB8888 de hasta {lado}×{lado} en memoria de video"))),
        }
    }

    /// Lleva la forma del puntero de una salida a la memoria que lee la tubería.
    fn copiar_cursor(&mut self, i: usize) -> Result<(), Fallo> {
        let Some(cursor) = self.pantallas.salidas.get(i).and_then(|s| s.activa.as_ref()).and_then(|a| a.cursor) else {
            self.pantallas.poner_puntero(i);
            return Ok(());
        };
        let b = self.bufer(cursor.bufer)?;
        let (Some(forma), Almacen::Video { desde }) = (b.forma, &b.bloque.almacen) else {
            return Err(argumento("el búfer del puntero ya no sirve"));
        };
        let (desde, paso) = (*desde, u64::from(b.paso));
        let lado = planos::lado_cursor(self.pantallas.placa.dce);
        let mut filas = Vec::new();
        for y in 0..forma.alto.min(lado) {
            let mut fila = alloc::vec![0u8; forma.ancho.min(lado) as usize * 4];
            self.gmc.leer_video(desde + u64::from(y) * paso, &mut fila)?;
            filas.push(fila);
        }
        self.pantallas.escribir_cursor(&mut self.gmc, i, &filas)?;
        self.pantallas.poner_puntero(i);
        Ok(())
    }

    // --- Hacer un cambio ------------------------------------------------------------------

    fn ejecutar(&mut self, pasos: &[Paso], ya: bool) -> Result<(), Fallo> {
        // Primero se apaga lo que se va o cambia de modo: así quedan libres
        // tuberías, PLL y transmisores.
        for p in pasos.iter().filter(|p| p.modo || p.destino.is_none()) {
            self.pantallas.apagar(p.salida)?;
        }
        for p in pasos {
            let Some(destino) = &p.destino else { continue };
            if p.modo {
                self.pantallas.encender(p.salida, destino.clone())?;
                self.copiar_cursor(p.salida)?;
            } else {
                let forma_del_cursor = destino.cursor.is_some();
                self.pantallas.actualizar(p.salida, destino.clone(), ya)?;
                if forma_del_cursor {
                    self.copiar_cursor(p.salida)?;
                }
            }
        }
        Ok(())
    }

    /// Lleva una salida a un estado que ya tuvo.
    fn volver(&mut self, i: usize, antes: Option<Activa>) -> Result<(), Fallo> {
        let Some(antes) = antes else { return self.pantallas.apagar(i) };
        let igual = self.pantallas.salidas[i].activa.as_ref().is_some_and(|a| {
            a.crtc == antes.crtc && a.senal == antes.senal && mismos_tiempos(&a.modo, &antes.modo)
        });
        if igual {
            self.pantallas.actualizar(i, antes, false)?;
        } else {
            self.pantallas.apagar(i)?;
            self.pantallas.encender(i, antes)?;
        }
        self.copiar_cursor(i)
    }

    /// Las pantallas como las dejó el firmware.
    fn como_el_firmware(&mut self) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        let de_firmware = self.de_firmware.clone();
        for i in 0..self.pantallas.salidas.len() {
            self.apagar_sonido(i);
            let Some(actual) = &self.pantallas.salidas[i].activa else { continue };
            let sigue = de_firmware.iter().any(|(n, a)| {
                *n == i && a.crtc == actual.crtc && a.senal == actual.senal && mismos_tiempos(&a.modo, &actual.modo)
            });
            if !sigue {
                fallos.extend(self.pantallas.apagar(i).err());
            }
        }
        fallos.extend(self.pantallas.cerrar_concentradores());
        for (i, a) in de_firmware {
            fallos.extend(self.volver(i, Some(a)).err().map(|f| f.en("volver a la imagen del firmware")));
        }
        fallos
    }

    /// Abre, cierra y relee los concentradores; dice si cambiaron los conectores.
    fn mirar_concentradores(&mut self) -> bool {
        if self.chip.dce().is_none() {
            return false;
        }
        self.concentradores_mirados = biblioteca::tiempo::monotonico();
        let mut notas = Vec::new();
        let cambio = self.pantallas.mirar_concentradores(&mut notas);
        for n in notas {
            self.diario.avisar(n);
        }
        cambio
    }

    fn apagar_sonido(&mut self, i: usize) {
        let (mmio, dce) = (self.mmio.clone(), self.pantallas.placa.dce);
        let Some(a) = self.pantallas.salidas.get_mut(i).and_then(|s| s.activa.as_mut()) else { return };
        if let (Some(pata), Some(hecha)) = (a.audio.take(), &a.hecha) {
            audio::apagar(&mmio, dce, hecha.dig, pata);
        }
    }

    // --- Vida ------------------------------------------------------------------------------

    /// Reinicia la cola colgada y dice cómo quedó.
    fn recuperar(&mut self, cola: Cola) -> String {
        self.recoger_trabajos();
        let arrastradas = self.motores.arrastradas(cola);
        for &perdida in arrastradas {
            self.clientes.cola_reiniciada(perdida);
        }
        // Las operaciones 2D van por la de copias y por la gráfica.
        if arrastradas.iter().any(|&c| c == Cola::Copias || c == Cola::Grafica) {
            self.olvidar_vallas();
        }
        if arrastradas.contains(&Cola::Grafica) {
            if let Some(s) = self.servicio.as_mut() {
                s.olvidar();
            }
        }
        let hecho = self.motores.reiniciar(&self.gmc, cola);
        // La que no vuelve sola pide reiniciar el chip entero.
        if self.motores.hay(cola) || self.chip.integrada() {
            return hecho;
        }
        match self.reiniciar_todo() {
            Ok(todo) => format!("{hecho}; {todo}"),
            Err(f) => {
                self.ausente |= f.causa == Causa::Ausente;
                format!("{hecho}; FALLO: reinicio de toda la gráfica: {f}")
            }
        }
    }

    /// Reinicia el chip entero y lo levanta como al despertar. Se pierden la
    /// memoria de video y todo lo que estuviera en las colas.
    fn reiniciar_todo(&mut self) -> Result<String, Fallo> {
        for cola in Cola::TODAS {
            self.clientes.cola_reiniciada(cola);
        }
        self.olvidar_vallas();
        if let Some(s) = self.servicio.as_mut() {
            s.olvidar();
        }
        let activas: Vec<(usize, Activa)> =
            self.pantallas.salidas.iter().enumerate().filter_map(|(i, s)| s.activa.clone().map(|a| (i, a))).collect();
        let mut notas = Vec::new();
        for &(i, _) in &activas {
            self.apagar_sonido(i);
            if let Err(f) = self.pantallas.apagar(i) {
                notas.push(format!("FALLO: {f}"));
            }
        }
        notas.extend(self.video.suspender(&mut medio(&mut self.gmc, &self.firmware, &self.pantallas.placa)));
        self.energia.soltar_ventilador();
        self.motores.detener(&self.gmc);
        if let Some(ih) = self.ih.as_mut() {
            ih.apagar(&self.mmio);
        }
        let tabla = self.gmc.guardar_tabla();
        reinicio::por_configuracion(&self.aparato, &self.mmio, self.chip)?;
        self.motores.revivir();
        notas.extend(self.levantar(Some(tabla), true)?.1);
        for (i, a) in activas {
            let puesta = self.pantallas.encender(i, a).and_then(|()| self.copiar_cursor(i));
            if let Err(f) = puesta {
                notas.push(format!("FALLO: conector {}: {f}", i + 1));
            }
        }
        self.pendientes.push(Suceso::Recuperado { perdio_memoria: true });
        notas.insert(0, String::from("gráfica entera reiniciada"));
        Ok(notas.join("; "))
    }

    /// Pone en marcha la gráfica después de dormir o de reiniciarla; `forzar`
    /// corre `ASIC_Init` aunque parezca en marcha. Da si hubo que empezar de
    /// cero.
    fn levantar(&mut self, tabla: Option<Vec<u8>>, forzar: bool) -> Result<(bool, Vec<String>), Fallo> {
        let mut notas = Vec::new();
        let en_marcha = !forzar && publicada(&self.mmio, self.chip);
        if !en_marcha {
            self.pantallas.placa.ordenes.borrow_mut().poner_en_marcha(&self.mmio).con("ASIC_Init")?;
            notas.push(String::from("ASIC_Init"));
        }
        let retomado = !en_marcha || !self.gmc.conserva();
        if let Err(f) = self.gmc.cargar_microcodigo(&self.firmware, self.chip) {
            notas.push(format!("FALLO: microcódigo del controlador de memoria: {f}"));
        }
        if let Some(t) = &tabla {
            self.gmc.reponer_tabla(t);
        }
        self.gmc.encender(false)?;
        if let Err(f) = self.clientes.reponer(&mut self.gmc) {
            notas.push(format!("FALLO: espacios de los programas: {f}"));
        }
        if retomado {
            self.pantallas.olvidar_cursores();
        }
        if let (Some(ih), Some(v)) = (self.ih.as_mut(), &self.vectores) {
            if let Err(f) = ih.encender(&self.mmio, self.gmc.perdida_bus(), !v.es_linea()) {
                notas.push(format!("FALLO: interrupciones: {f}"));
            }
        }
        self.atascada = [None; Cola::CUANTAS];
        notas.extend(self.motores.encender(&self.gmc));
        // UVD y VCE recuperan su memoria y la energía sus compuertas, sus
        // relojes y el ventilador automático.
        notas.extend(self.video.reanudar(&mut medio(&mut self.gmc, &self.firmware, &self.pantallas.placa)));
        notas.extend(self.energia.reanudar(
            &self.mmio,
            &mut self.pantallas.placa.ordenes.borrow_mut(),
            &self.aparato,
        ));
        for s in self.pantallas.salidas.iter().filter(|s| s.rama.is_none()) {
            if retomado {
                if let Err(f) = self.pantallas.placa.consola().iniciar_transmisor(&s.camino) {
                    notas.push(format!("FALLO: transmisor: {f}"));
                }
            }
            if let Some(n) = s.camino.hpd {
                salidas::preparar_hpd(&self.mmio, self.pantallas.placa.dce, n);
            }
        }
        Ok((retomado, notas))
    }

    /// Anota los trabajos de los programas que terminaron.
    fn recoger_trabajos(&mut self) {
        for aviso in self.clientes.recoger(&self.gmc, &self.motores) {
            self.diario.anotar(aviso);
        }
    }

    /// Espera lo que un programa tenga en las colas antes de tocar su espacio.
    fn esperar_cliente(&mut self, cliente: u32) {
        let pendiente = self.clientes.pendiente(cliente);
        for cola in Cola::TODAS {
            let Some(tanda) = pendiente[cola.numero()] else { continue };
            if self.motores.hay(cola) && self.motores.esperar(&self.gmc, cola, tanda, cola.plazo_us()).is_err() {
                let hecho = self.recuperar(cola);
                self.pendientes.push(Suceso::Aviso(hecho));
            }
        }
        self.recoger_trabajos();
    }

    /// Un espacio dejó de usar un búfer.
    fn soltar_uso(&mut self, id: u32) -> Result<(), Fallo> {
        if let Some(b) = self.bufers.get_mut(&id) {
            b.usos = b.usos.saturating_sub(1);
        } else if let Some(b) = self.huerfanos.get_mut(&id) {
            b.usos = b.usos.saturating_sub(1);
            if b.usos == 0 {
                if let Some(b) = self.huerfanos.remove(&id) {
                    self.gmc.soltar(b.bloque)?;
                }
            }
        }
        Ok(())
    }

    fn olvidar_vallas(&mut self) {
        self.epoca = self.epoca.wrapping_add(1);
        self.vallas.clear();
    }

    /// La valla de una operación 2D: la época y un número que solo crece.
    fn anotar_valla(&mut self, cola: Cola, tanda: u32) -> u64 {
        self.ultima_valla = self.ultima_valla.wrapping_add(1);
        if self.vallas.len() >= VALLAS_RECORDADAS {
            self.vallas.pop_front();
        }
        self.vallas.push_back((self.ultima_valla, cola, tanda));
        self.epoca << 32 | u64::from(self.ultima_valla)
    }

    /// Espera una tanda; si vence, recupera el motor.
    fn esperar_tanda(&mut self, cola: Cola, tanda: u32, plazo_us: u64) -> Result<(), Fallo> {
        if let Err(f) = self.motores.esperar(&self.gmc, cola, tanda, plazo_us) {
            let hecho = self.recuperar(cola);
            return Err(Fallo::nuevo(f.causa, format!("{}; {hecho}", f.texto)));
        }
        Ok(())
    }

    /// Las operaciones 2D se hacen en orden aunque cambien de motor: antes de
    /// mandar a `cola` se espera a la última si fue por otra.
    fn tras_la_ultima(&mut self, cola: Cola) -> Result<(), Fallo> {
        match self.vallas.back() {
            Some(&(_, otra, tanda)) if otra != cola => self.esperar_tanda(otra, tanda, otra.plazo_us()),
            _ => Ok(()),
        }
    }

    /// El búfer como superficie que se puede dibujar o leer.
    fn superficie_de(&self, id: u32) -> Result<Superficie, Fallo> {
        let b = self.bufer(id)?;
        let forma = b.forma.ok_or_else(|| argumento(format!("el búfer {id} no tiene forma de imagen")))?;
        let formato =
            forma.formato.pixel().ok_or_else(|| Fallo::no_soportado("operar con ese formato de píxel"))?;
        Ok(Superficie { direccion: b.bloque.direccion, ancho: forma.ancho, alto: forma.alto, paso: b.paso, formato })
    }

    /// Mezclar, escalar y convertir: un rectángulo con textura por la cola
    /// gráfica.
    fn trazar(&mut self, o: &Operacion2d) -> Result<u64, Fallo> {
        if self.servicio.is_none() || !self.motores.hay(Cola::Grafica) {
            return Err(Fallo::no_soportado("mezclar, escalar o convertir sin la cola gráfica en marcha"));
        }
        if o.origen == o.destino {
            return Err(Fallo::no_soportado("mezclar, escalar o convertir un búfer sobre sí mismo"));
        }
        let rectangulo = |z: &Zona2d| Rectangulo { x: z.x, y: z.y, ancho: z.ancho, alto: z.alto };
        let (mut filtro, mut mezcla, mut alfa) = (Filtro::Vecino, Mezcla::Ninguna, 1.0);
        let hasta = match o.que {
            Que2d::Escalar { bilineal } => {
                if bilineal {
                    filtro = Filtro::Bilineal;
                }
                o.hasta
            }
            // Las demás van a tamaño original, desde la esquina de `hasta`.
            _ => Zona2d { x: o.hasta.x, y: o.hasta.y, ancho: o.desde.ancho, alto: o.desde.alto },
        };
        if let Que2d::Mezclar { alfa: global } = o.que {
            mezcla = Mezcla::Premultiplicada;
            alfa = f32::from(global) / 255.0;
        }
        self.zona(o.origen, &o.desde)?;
        self.zona(o.destino, &hasta)?;
        if o.desde.ancho == 0 || o.desde.alto == 0 || hasta.ancho == 0 || hasta.alto == 0 {
            return Err(argumento("una zona vacía"));
        }
        let t = Trazado {
            destino: self.superficie_de(o.destino)?,
            origen: self.superficie_de(o.origen)?,
            desde: rectangulo(&o.desde),
            hasta: rectangulo(&hasta),
            filtro,
            mezcla,
            alfa,
        };
        self.tras_la_ultima(Cola::Grafica)?;
        let Some(s) = self.servicio.as_mut() else {
            return Err(Fallo::no_soportado("mezclar, escalar o convertir"));
        };
        match s.trazar(&self.gmc, &mut self.motores, &t) {
            Ok(tanda) => Ok(self.anotar_valla(Cola::Grafica, tanda)),
            Err(f) if f.causa == Causa::PlazoVencido => {
                let hecho = self.recuperar(Cola::Grafica);
                Err(Fallo::nuevo(f.causa, format!("{}; {hecho}", f.texto)))
            }
            Err(f) => Err(f),
        }
    }

    /// Dibuja una superficie sobre otra en memoria del sistema y la compara.
    fn probar_dibujo(&mut self) -> Result<String, Fallo> {
        const LADO: u32 = 64;
        const COLOR: u32 = 0x0033_6699;
        if self.servicio.is_none() || !self.motores.hay(Cola::Grafica) {
            return Err(Fallo::no_soportado("no hay cola gráfica en marcha"));
        }
        let largo = u64::from(LADO) * u64::from(LADO) * 4;
        let origen = self.gmc.reservar_sistema(largo)?;
        let destino = match self.gmc.reservar_sistema(largo) {
            Ok(d) => d,
            Err(f) => {
                self.gmc.soltar(origen)?;
                return Err(f);
            }
        };
        let resultado = (|| -> Result<String, Fallo> {
            let (Some(o), Some(d)) = (origen.tramos(), destino.tramos()) else {
                return Err(Fallo::protocolo("el bloque no es del sistema"));
            };
            let palabras = (LADO * LADO) as usize;
            for n in 0..palabras {
                o.escribir::<u32>(n * 4, COLOR);
                d.escribir::<u32>(n * 4, 0);
            }
            dma::publicar();
            self.gmc.vaciar_hdp();
            let superficie = |direccion| Superficie {
                direccion,
                ancho: LADO,
                alto: LADO,
                paso: LADO * 4,
                formato: FormatoPixel::Xrgb8888,
            };
            let entero = Rectangulo { x: 0, y: 0, ancho: LADO, alto: LADO };
            let t = Trazado {
                destino: superficie(destino.direccion),
                origen: superficie(origen.direccion),
                desde: entero,
                hasta: entero,
                filtro: Filtro::Vecino,
                mezcla: Mezcla::Ninguna,
                alfa: 1.0,
            };
            let s = self.servicio.as_mut().ok_or_else(|| Fallo::protocolo("sin dibujo"))?;
            let tanda = s.trazar(&self.gmc, &mut self.motores, &t)?;
            self.motores.esperar(&self.gmc, Cola::Grafica, tanda, Cola::Grafica.plazo_us())?;
            dma::recoger();
            for n in 0..palabras {
                let leido = d.leer32(n * 4) & 0x00ff_ffff;
                if leido != COLOR {
                    return Err(Fallo::protocolo(format!("en el píxel {n} llegó {leido:#08x}")));
                }
            }
            Ok(format!("{LADO}×{LADO} con textura, igual píxel a píxel"))
        })();
        if resultado.as_ref().is_err_and(|f| f.causa == Causa::PlazoVencido) {
            // La cola puede seguir usando los bloques: primero se reinicia.
            let hecho = self.recuperar(Cola::Grafica);
            self.diario.avisar(hecho);
        }
        self.gmc.soltar(origen)?;
        self.gmc.soltar(destino)?;
        resultado
    }

    /// Hay trabajo sin terminar en alguna cola.
    fn ocupada(&self) -> bool {
        Cola::TODAS.iter().any(|&c| self.motores.atrasada(c).is_some())
    }

    /// El video no toca una gráfica quitada ni dormida.
    fn despierta(&self) -> Result<(), Fallo> {
        if self.ausente {
            return Err(Fallo::ausente("la gráfica"));
        }
        if self.dormida.is_some() {
            return Err(Fallo::nuevo(Causa::Suspendido, "la gráfica está suspendida"));
        }
        Ok(())
    }

    fn zona(&self, id: u32, z: &Zona2d) -> Result<(u64, u64), Fallo> {
        let b = self.bufer(id)?;
        let forma = b.forma.ok_or_else(|| argumento(format!("el búfer {id} no tiene forma de imagen")))?;
        if forma.formato.pixel().is_none() {
            return Err(Fallo::no_soportado("operar con ese formato de píxel"));
        }
        let cabe = |desde: u32, largo: u32, lado: u32| desde.checked_add(largo).is_some_and(|f| f <= lado);
        if !cabe(z.x, z.ancho, forma.ancho) || !cabe(z.y, z.alto, forma.alto) {
            return Err(argumento(format!("la zona {z:?} se sale del búfer de {}×{}", forma.ancho, forma.alto)));
        }
        let inicio = b.bloque.direccion + u64::from(z.y) * u64::from(b.paso) + u64::from(z.x) * 4;
        Ok((inicio, u64::from(b.paso)))
    }

    fn probar_copias(&mut self) -> Result<String, Fallo> {
        const LARGO: u64 = 64 << 10;
        const DIBUJO: u32 = 0x1234_abcd;
        if !self.motores.hay(Cola::Copias) {
            return Err(Fallo::no_soportado("no hay motor de copias en este chip"));
        }
        let video = self.gmc.reservar_video(LARGO, 4096)?;
        let sistema = match self.gmc.reservar_sistema(LARGO) {
            Ok(s) => s,
            Err(f) => {
                self.gmc.soltar(video)?;
                return Err(f);
            }
        };
        let resultado = (|| -> Result<String, Fallo> {
            let c = self.motores.copias.as_mut().ok_or_else(|| Fallo::protocolo("sin motor de copias"))?;
            self.gmc.vaciar_hdp();
            let numero = c.hacer(
                &self.gmc,
                [
                    Tarea::Rellenar { destino: video.direccion, valor: DIBUJO, bytes: LARGO },
                    Tarea::Copiar { origen: video.direccion, destino: sistema.direccion, bytes: LARGO },
                ],
            )?;
            c.esperar(&self.gmc, numero, Cola::Copias.plazo_us())?;
            let t = sistema.tramos().ok_or_else(|| Fallo::protocolo("el bloque no es del sistema"))?;
            for n in 0..LARGO as usize / 4 {
                let leido = t.leer32(n * 4);
                if leido != DIBUJO {
                    return Err(Fallo::protocolo(format!("en el byte {:#x} llegó {leido:#010x}", n * 4)));
                }
            }
            Ok(format!("{} KiB rellenados y copiados por {}", LARGO >> 10, c.nombre()))
        })();
        self.gmc.soltar(video)?;
        self.gmc.soltar(sistema)?;
        resultado
    }

    /// Una escritura mandada como lo haría un programa: a través de su espacio
    /// de direcciones.
    fn probar_espacio(&mut self, cola: Cola) -> Result<String, Fallo> {
        const LARGO: u64 = 16 << 10;
        const DIBUJO: u32 = 0x5a5a_1234;
        if !self.motores.hay(cola) {
            return Err(Fallo::no_soportado("esta cola no está en marcha"));
        }
        let cliente = self.abrir_cliente()?;
        let bufer = self.crear_bufer(&PedidoBufer { bytes: LARGO, forma: None, donde: Donde::Sistema });
        let bufer = match bufer {
            Ok(b) => b,
            Err(f) => {
                self.cerrar_cliente(cliente)?;
                return Err(f);
            }
        };
        let resultado = (|| -> Result<String, Fallo> {
            self.mapear(cliente, bufer.id, INICIO_CLIENTE, true, false)?;
            let (baja, alta) = (INICIO_CLIENTE as u32, (INICIO_CLIENTE >> 32) as u32);
            // El motor de copias rellena todo; la cola gráfica escribe dos
            // palabras (`WRITE_DATA` a memoria, con confirmación).
            let (ordenes, motor, palabras) = match (cola, self.chip.familia()) {
                (Cola::Copias, Familia::Si) => {
                    let o = alloc::vec![0xd << 28 | (LARGO / 4) as u32, baja, DIBUJO, alta << 16];
                    (o, Motor::Copias, LARGO as usize / 4)
                }
                (Cola::Copias, _) => (alloc::vec![11, baja, alta, DIBUJO, LARGO as u32], Motor::Copias, LARGO as usize / 4),
                (Cola::Grafica | Cola::Computo, _) => {
                    let o = alloc::vec![pm4::paquete(pm4::ESCRIBIR_DATOS, 5), 5 << 8 | 1 << 20, baja, alta, DIBUJO, DIBUJO];
                    (o, if cola == Cola::Grafica { Motor::Graficos } else { Motor::Computo }, 2)
                }
            };
            let trabajo = self.ordenar(cliente, motor, &ordenes)?;
            self.esperar_trabajo(trabajo)?;
            let t = self
                .bufer(bufer.id)?
                .bloque
                .tramos()
                .ok_or_else(|| Fallo::protocolo("el bloque no es del sistema"))?;
            for n in 0..palabras {
                let leido = t.leer32(n * 4);
                if leido != DIBUJO {
                    return Err(Fallo::protocolo(format!("en el byte {:#x} llegó {leido:#010x}", n * 4)));
                }
            }
            Ok(format!("{} bytes escritos desde el espacio de un programa", palabras * 4))
        })();
        self.cerrar_cliente(cliente)?;
        self.destruir_bufer(bufer.id)?;
        resultado
    }
}

impl Comun for Radeon {
    fn describir(&self) -> String {
        let mut t = format!(
            "{} (GCN), {} MiB de video ({} a la vista, {} libres)\nBIOS de video: {}\n",
            self.chip.nombre(),
            self.gmc.video >> 20,
            self.gmc.visible >> 20,
            self.gmc.video_libre() >> 20,
            self.origen_del_bios
        );
        for (i, s) in self.pantallas.salidas.iter().enumerate() {
            t.push_str(&format!("conector {}: {:?}, {}", i + 1, s.camino.tipo, if s.conectado { "conectado" } else { "vacío" }));
            if let Some(a) = &s.activa {
                t.push_str(&format!(
                    ", {}×{} a {} kHz por {} en la tubería {}",
                    a.modo.ancho,
                    a.modo.alto,
                    a.modo.reloj_khz,
                    modo::Consola::nombre_senal(a.senal),
                    a.crtc
                ));
            }
            t.push('\n');
        }
        match &self.motores.copias {
            Some(c) => t.push_str(&format!("copias: {} (tanda {})\n", c.nombre(), c.ultima())),
            None => t.push_str("sin motor de copias\n"),
        }
        match &self.motores.grafica {
            Some(g) => t.push_str(&format!("gráficos: cola gráfica (tanda {})\n", g.ultima())),
            None => t.push_str("sin cola gráfica\n"),
        }
        match &self.motores.computo {
            Some(c) => t.push_str(&format!("cómputo: cola de cómputo (tanda {})\n", c.ultima())),
            None => t.push_str("sin cola de cómputo\n"),
        }
        match &self.ih {
            Some(ih) => t.push_str(&format!("interrupciones: anillo lleno {} veces\n", ih.perdidas)),
            None => t.push_str("sin interrupciones\n"),
        }
        if let Some(mc) = energia::temperatura(&self.mmio, self.chip) {
            t.push_str(&format!("temperatura: {} °C\n", mc / 1000));
        }
        t.push_str(&self.video.describir());
        t.push_str(&self.energia.describir());
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for i in 0..self.pantallas.salidas.len() {
            if let Err(f) = self.pantallas.apagar(i) {
                notas.push(format!("FALLO: {f}"));
            }
            if let Some(n) = self.pantallas.salidas[i].camino.hpd {
                salidas::callar_hpd(&self.mmio, self.pantallas.placa.dce, n);
            }
        }
        self.pantallas.olvidar_concentradores();
        notas.push(String::from("pantallas apagadas"));
        for cola in Cola::TODAS {
            if let Some(tanda) = self.motores.atrasada(cola) {
                if let Err(f) = self.motores.esperar(&self.gmc, cola, tanda, cola.plazo_us()) {
                    notas.push(format!("FALLO: {f}"));
                }
            }
        }
        self.recoger_trabajos();
        for cola in Cola::TODAS {
            self.clientes.cola_reiniciada(cola);
        }
        notas.extend(self.video.suspender(&mut medio(&mut self.gmc, &self.firmware, &self.pantallas.placa)));
        notas.extend(self.energia.suspender(&self.mmio, &mut self.pantallas.placa.ordenes.borrow_mut()));
        self.motores.detener(&self.gmc);
        if let Some(ih) = self.ih.as_mut() {
            ih.apagar(&self.mmio);
        }
        self.dormida = Some(self.gmc.guardar_tabla());
        self.gmc.marcar();
        notas.push(String::from("motores e interrupciones detenidos"));
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let tabla = self.dormida.take();
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        if self.mmio.ausente(reg::CONFIG_MEMSIZE) && self.mmio.ausente(reg::MC_VM_FB_LOCATION) {
            self.ausente = true;
            return Err(Fallo::ausente("la gráfica"));
        }
        self.olvidar_vallas();
        if let Some(s) = self.servicio.as_mut() {
            s.olvidar();
        }
        let (retomado, notas) = self.levantar(tabla, false)?;
        self.mirar_concentradores();
        Ok(Reanudacion { retomado, perdidas: 0, notas })
    }
}

impl ControladorVideo for Radeon {
    fn grafica(&self) -> String {
        format!("AMD Radeon ({})", self.chip.nombre())
    }

    fn capacidades(&self) -> Capacidades {
        let salidas = self.chip.dce().is_some();
        let lado = planos::lado_cursor(self.pantallas.placa.dce);
        Capacidades {
            pantallas: if salidas { self.chip.tuberias() as u32 } else { 0 },
            superpuestos: 0,
            cursor: salidas.then_some((lado, lado)),
            lado_maximo: LADO_MAXIMO,
            formatos: alloc::vec![Formato::Xrgb8888, Formato::Argb8888, Formato::Xrgb2101010],
            vsync: self.ih.is_some(),
            cambio_con_aviso: self.ih.is_some(),
            inmediato: true,
            gama: 256,
            variable: salidas && self.pantallas.placa.dce >= Dce::V8,
            bits: if salidas { 10 } else { 8 },
            hdr: salidas,
            sonido: salidas,
            mst: salidas,
            operaciones: {
                let mut o = 0;
                if self.motores.hay(Cola::Copias) {
                    o |= operaciones::LLENAR | operaciones::COPIAR;
                }
                if self.servicio.is_some() && self.motores.hay(Cola::Grafica) {
                    o |= operaciones::MEZCLAR | operaciones::ESCALAR | operaciones::CONVERTIR;
                }
                o
            },
            dibuja: self.servicio.is_some() && self.motores.hay(Cola::Grafica),
            motores: {
                let mut m = Vec::new();
                if self.motores.hay(Cola::Grafica) {
                    m.push(Motor::Graficos);
                }
                if self.motores.hay(Cola::Computo) {
                    m.push(Motor::Computo);
                }
                if self.motores.hay(Cola::Copias) {
                    m.push(Motor::Copias);
                }
                m
            },
            arquitectura: String::from(match self.chip.familia() {
                _ if !Cola::TODAS.iter().any(|&c| self.motores.hay(c)) => "",
                Familia::Si => "gfx6",
                Familia::Ci => "gfx7",
                Familia::Vi => "gfx8",
            }),
            codecs: video::capacidades(self.chip),
            ..Capacidades::default()
        }
    }

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        if self.mmio.ausente(reg::CONFIG_MEMSIZE) && self.mmio.ausente(reg::MC_VM_FB_LOCATION) {
            self.ausente = true;
            return Err(Fallo::ausente("la gráfica"));
        }
        self.mirar_concentradores();
        let mut lista = Vec::new();
        for i in 0..self.pantallas.salidas.len() {
            let rama = match &self.pantallas.salidas[i].rama {
                // La que se fue ya no está, salvo que siga encendida.
                Some(r) if r.retirada && self.pantallas.salidas[i].activa.is_none() => continue,
                Some(r) => Some((r.padre as u32 + 1, r.puertos.clone())),
                None => None,
            };
            let conectado = self.pantallas.presente(i);
            let brillo_por_grafica = self.pantallas.placa.relojes.brillo_por_grafica;
            let s = &mut self.pantallas.salidas[i];
            if s.conectado != conectado {
                s.edid = None;
                s.conectado = conectado;
            }
            lista.push(EstadoConector {
                id: i as u32 + 1,
                tipo: s.camino.tipo,
                // Con un concentrador, los monitores son las ramas.
                conectado: conectado && s.red.is_none(),
                rama,
                brillo: s.panel() && (s.brillo.is_some() || brillo_por_grafica),
            });
        }
        Ok(lista)
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        let i = self.indice(conector)?;
        self.pantallas.edid(i)
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        let i = self.indice(conector)?;
        if self.pantallas.salidas[i].camino.tipo != TipoConector::Lvds || self.pantallas.edid_guardado(i).is_ok() {
            return Ok(None);
        }
        Ok(tablas::modo_del_panel(self.pantallas.placa.ordenes.borrow().atom()).map(|m| alloc::vec![m]))
    }

    fn encendidas(&self) -> Vec<Encendida> {
        let mut orden: Vec<usize> = self.de_firmware.iter().map(|(i, _)| *i).collect();
        orden.extend((0..self.pantallas.salidas.len()).filter(|i| !self.de_firmware.iter().any(|(n, _)| n == i)));
        orden
            .into_iter()
            .filter_map(|i| {
                let s = self.pantallas.salidas.get(i)?;
                let a = s.activa.as_ref()?;
                Some(Encendida {
                    conector: i as u32 + 1,
                    modo: a.modo,
                    senal: tipo_de_senal(&s.camino, a.senal),
                    reloj_khz: a.modo.reloj_khz,
                    superficie: a.superficie,
                })
            })
            .collect()
    }

    fn i2c_monitor(&mut self, conector: u32, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> Result<(), Fallo> {
        let i = self.indice(conector)?;
        if self.pantallas.salidas[i].rama.is_some() || self.pantallas.salidas[i].red.is_some() {
            return Err(Fallo::no_soportado("el I²C de un monitor detrás de un concentrador"));
        }
        let camino = self.pantallas.salidas[i].camino.clone();
        self.pantallas.placa.enlazado(&camino).con_ddc(|d| {
            let mut tramos = Vec::new();
            if !escribir.is_empty() {
                tramos.push(Tramo { direccion, datos: Datos::Escribir(escribir) });
            }
            if !leer.is_empty() {
                tramos.push(Tramo { direccion, datos: Datos::Leer(leer) });
            }
            if tramos.is_empty() { Ok(()) } else { d.transferir(&mut tramos) }
        })
    }

    fn crear_bufer(&mut self, pedido: &PedidoBufer) -> Result<BuferCreado, Fallo> {
        let (paso, bytes) = match pedido.forma {
            Some(f) => {
                if f.ancho == 0 || f.alto == 0 || f.ancho > LADO_MAXIMO || f.alto > LADO_MAXIMO {
                    return Err(argumento(format!("un búfer de {}×{}", f.ancho, f.alto)));
                }
                let paso = (f.ancho * f.formato.bytes()).next_multiple_of(256);
                let alto = if f.formato.con_croma() { f.alto + f.alto.div_ceil(2) } else { f.alto };
                (paso, u64::from(paso) * u64::from(alto))
            }
            None => (0, pedido.bytes),
        };
        let bloque = match pedido.donde {
            Donde::Video => self.gmc.reservar_video(bytes, 4096)?,
            Donde::Sistema => self.gmc.reservar_sistema(bytes)?,
        };
        let memoria = match self.gmc.rebanada(&bloque) {
            Ok(m) => m,
            Err(f) => {
                self.gmc.soltar(bloque)?;
                return Err(f);
            }
        };
        let id = self.siguiente_bufer;
        self.siguiente_bufer =
            id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de búfer"))?;
        let creado = BuferCreado { id, paso, bytes: bloque.largo, direccion: bloque.direccion, memoria };
        self.bufers.insert(id, Bufer { bloque, forma: pedido.forma, paso, usos: 0 });
        Ok(creado)
    }

    fn destruir_bufer(&mut self, bufer: u32) -> Result<(), Fallo> {
        if self.pantallas.salidas.iter().any(|s| s.activa.as_ref().is_some_and(|a| a.imagen == Some(bufer))) {
            return Err(argumento(format!("el búfer {bufer} se está mostrando")));
        }
        let b = self.bufers.remove(&bufer).ok_or_else(|| argumento(format!("no existe el búfer {bufer}")))?;
        if b.usos > 0 {
            // Se suelta cuando el último programa lo desmapee.
            self.huerfanos.insert(bufer, b);
            return Ok(());
        }
        self.gmc.soltar(b.bloque)
    }

    fn imagen_nucleo(&self, bufer: u32) -> Option<(&Memoria, u64)> {
        match self.bufers.get(&bufer)?.bloque.almacen {
            Almacen::Video { desde } => Some((self.gmc.bar0(), desde)),
            Almacen::Sistema { .. } => None,
        }
    }

    fn memoria(&self) -> EstadoMemoria {
        EstadoMemoria {
            video: self.gmc.video,
            visible: self.gmc.visible,
            video_libre: self.gmc.video_libre(),
            sistema: self.gmc.sistema_tomado,
        }
    }

    fn comprobar(&mut self, cambios: &[CambioPantalla]) -> Result<(), Fallo> {
        self.planear(cambios).map(|_| ())
    }

    fn aplicar(&mut self, cambios: &[CambioPantalla], cuando: Cuando) -> Result<(), Fallo> {
        if matches!(cuando, Cuando::ConAviso(_)) && self.ih.is_none() {
            return Err(Fallo::no_soportado("avisar cuándo entra un cambio sin interrupciones"));
        }
        let pasos = self.planear(cambios)?;
        self.gmc.vaciar_hdp();
        let antes: Vec<(usize, Option<Activa>)> =
            pasos.iter().map(|p| (p.salida, self.pantallas.salidas[p.salida].activa.clone())).collect();
        if let Err(mut fallo) = self.ejecutar(&pasos, cuando == Cuando::Inmediato) {
            // Entra entero o no entra: se vuelve a lo que había.
            for p in &pasos {
                if let Err(f) = self.pantallas.apagar(p.salida) {
                    fallo.texto.push_str(&format!("; al deshacer: {f}"));
                }
            }
            for (i, estado) in antes {
                if estado.is_some() {
                    if let Err(f) = self.volver(i, estado) {
                        fallo.texto.push_str(&format!("; al volver a lo anterior: {f}"));
                    }
                }
            }
            return Err(fallo);
        }
        match cuando {
            Cuando::EnVsync => {
                for p in pasos.iter().filter(|p| !p.modo && p.destino.is_some()) {
                    self.pantallas.esperar_entrada(p.salida)?;
                }
            }
            Cuando::ConAviso(marca) => {
                let (mmio, dce) = (self.mmio.clone(), self.pantallas.placa.dce);
                for p in &pasos {
                    match self.pantallas.salidas[p.salida].activa.as_mut() {
                        Some(a) => {
                            a.marca = Some(marca);
                            planos::avisar_vsync(&mmio, dce, a.crtc, true);
                        }
                        None => self.pendientes.push(Suceso::Entro {
                            conector: p.salida as u32 + 1,
                            marca,
                            instante: biblioteca::tiempo::monotonico(),
                        }),
                    }
                }
            }
            Cuando::Ahora | Cuando::Inmediato => {}
        }
        Ok(())
    }

    fn terminar_cambio(&mut self, conector: u32) -> Result<(), Fallo> {
        let i = self.indice(conector)?;
        self.pantallas.esperar_entrada(i)
    }

    fn mover_cursor(&mut self, conector: u32, x: i32, y: i32) -> Result<(), Fallo> {
        let i = self.indice(conector)?;
        let a = self.pantallas.salidas[i].activa.as_mut().ok_or_else(|| no_hay(i))?;
        a.posicion = (x, y);
        self.pantallas.poner_puntero(i);
        Ok(())
    }

    fn esperar_vsync(&mut self, conector: u32) -> Result<i64, Fallo> {
        let i = self.indice(conector)?;
        let crtc = self.activa(i)?.crtc;
        let (mmio, dce) = (&self.mmio, self.pantallas.placa.dce);
        let antes = planos::contador(mmio, dce, crtc);
        if !espera::hasta(100_000, || planos::contador(mmio, dce, crtc) != antes) {
            return Err(Fallo::plazo("la tubería no llega al blanqueo"));
        }
        Ok(biblioteca::tiempo::monotonico())
    }

    fn avisar_vsync(&mut self, conector: u32, si: bool) -> Result<bool, Fallo> {
        let i = self.indice(conector)?;
        if self.ih.is_none() {
            return Ok(false);
        }
        let (mmio, dce) = (self.mmio.clone(), self.pantallas.placa.dce);
        let a = self.pantallas.salidas[i].activa.as_mut().ok_or_else(|| no_hay(i))?;
        a.avisar = si;
        planos::avisar_vsync(&mmio, dce, a.crtc, si || a.marca.is_some());
        Ok(si)
    }

    fn comprobar_imagen(&mut self, conector: u32, bufer: u32) -> Result<Option<String>, Fallo> {
        let i = self.indice(conector)?;
        let a = self.activa(i)?;
        if a.imagen != Some(bufer) || self.pantallas.saliendo(a) {
            return Ok(None);
        }
        let crtc = a.crtc;
        self.pantallas.placa.consola().arrancar_tuberia(crtc)?;
        if !self.pantallas.saliendo(self.activa(i)?) {
            return Err(Fallo::protocolo(format!("la imagen no sale por la tubería {crtc}: {}", self.describir())));
        }
        Ok(Some(format!("la tubería {crtc} estaba sin imagen y se volvió a encender")))
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        self.como_el_firmware()
    }

    fn asegurar_imagen(&mut self) -> Result<Option<String>, Fallo> {
        let se_ve = self.de_firmware.iter().all(|(i, f)| {
            self.pantallas.salidas.get(*i).and_then(|s| s.activa.as_ref()).is_some_and(|a| {
                self.pantallas.saliendo(a)
                    && a.superficie.map(|s| s.direccion) == f.superficie.map(|s| s.direccion)
            })
        });
        if se_ve {
            return Ok(None);
        }
        match self.como_el_firmware().into_iter().next() {
            Some(f) => Err(f),
            None => Ok(Some(String::from("la imagen del firmware no se veía: se encendieron de nuevo sus salidas"))),
        }
    }

    fn encender_audio(&mut self, conector: u32, monitor: &AudioMonitor) -> Result<(), Fallo> {
        let i = self.indice(conector)?;
        // El reloj de sonido es uno: suena una salida a la vez.
        for n in 0..self.pantallas.salidas.len() {
            self.apagar_sonido(n);
        }
        let (mmio, chip, dce) = (self.mmio.clone(), self.chip, self.pantallas.placa.dce);
        let (panel, relojes) = (self.pantallas.salidas[i].panel(), self.pantallas.placa.relojes);
        let a = self.pantallas.salidas[i].activa.as_mut().ok_or_else(|| no_hay(i))?;
        let enlace = match a.senal {
            modo_senal::HDMI => audio::Enlace::Hdmi {
                pixel_khz: a.modo.reloj_khz,
                cable_khz: a.color.cable_khz(a.modo.reloj_khz, true),
                profundo: a.color.profundo(),
            },
            modo_senal::DP if !panel => audio::Enlace::DisplayPort {
                referencia_khz: audio::referencia_dp(&mmio, chip, dce, &relojes)?,
            },
            _ => return Err(Fallo::no_soportado("el sonido por una salida que no es HDMI ni DisplayPort")),
        };
        let Some(hecha) = &a.hecha else { return Err(Fallo::protocolo("la salida no tiene codificador")) };
        if a.heredada {
            return Err(Fallo::no_soportado("el sonido por una salida que sigue como la dejó el firmware"));
        }
        let pata = audio::elegir_pata(&mmio, chip, dce, &[])
            .ok_or_else(|| Fallo::no_soportado("la placa no cablea ninguna salida de sonido"))?;
        audio::encender(&mmio, dce, hecha.dig, a.crtc, pata, enlace, monitor)?;
        a.audio = Some(pata);
        Ok(())
    }

    fn apagar_audio(&mut self, conector: u32) {
        if let Ok(i) = self.indice(conector) {
            self.apagar_sonido(i);
        }
    }

    fn brillo(&mut self, conector: u32) -> Result<u16, Fallo> {
        let i = self.indice(conector)?;
        let s = &self.pantallas.salidas[i];
        if !s.panel() {
            return Err(Fallo::no_soportado("el brillo de un monitor externo"));
        }
        match s.brillo {
            Some(b) => {
                let enlazado = self.pantallas.placa.enlazado(&s.camino);
                let mut aux = enlazado.aux().ok_or_else(|| Fallo::protocolo("el panel no tiene canal AUX"))?;
                b.leer(&mut aux)
            }
            None if self.pantallas.placa.relojes.brillo_por_grafica => {
                Ok(u16::from(self.pantallas.placa.consola().nivel_de_luz()) * 257)
            }
            None => Err(Fallo::no_soportado("el brillo de este panel lo gobierna la máquina")),
        }
    }

    fn fijar_brillo(&mut self, conector: u32, brillo: u16) -> Result<(), Fallo> {
        let i = self.indice(conector)?;
        let s = &self.pantallas.salidas[i];
        if !s.panel() {
            return Err(Fallo::no_soportado("el brillo de un monitor externo"));
        }
        match s.brillo {
            Some(b) => {
                let enlazado = self.pantallas.placa.enlazado(&s.camino);
                let mut aux = enlazado.aux().ok_or_else(|| Fallo::protocolo("el panel no tiene canal AUX"))?;
                b.encender(&mut aux, brillo)
            }
            None => self.pantallas.placa.consola().fijar_nivel_de_luz(&s.camino, (brillo >> 8) as u8),
        }
    }

    fn abrir_cliente(&mut self) -> Result<u32, Fallo> {
        if !Cola::TODAS.iter().any(|&c| self.motores.hay(c)) {
            return Err(Fallo::no_soportado("los trabajos de los programas sin colas en marcha"));
        }
        self.clientes.abrir(&mut self.gmc)
    }

    fn cerrar_cliente(&mut self, cliente: u32) -> Result<(), Fallo> {
        self.esperar_cliente(cliente);
        let codecs = if self.ausente || self.dormida.is_some() {
            Ok(())
        } else {
            self.video.cerrar_cliente(&mut medio(&mut self.gmc, &self.firmware, &self.pantallas.placa), cliente)
        };
        for bufer in self.clientes.cerrar(&mut self.gmc, cliente)? {
            self.soltar_uso(bufer)?;
        }
        codecs
    }

    fn abrir_codec(&mut self, cliente: u32, pedido: &PedidoCodec) -> Result<u32, Fallo> {
        self.despierta()?;
        let mut medio = medio(&mut self.gmc, &self.firmware, &self.pantallas.placa);
        self.video.abrir(&mut medio, cliente, pedido)
    }

    fn cerrar_codec(&mut self, codec: u32) -> Result<(), Fallo> {
        self.despierta()?;
        self.video.cerrar(&mut medio(&mut self.gmc, &self.firmware, &self.pantallas.placa), codec)
    }

    fn decodificar(&mut self, codec: u32, cuadro: &Decodificar<'_>) -> Result<u64, Fallo> {
        self.despierta()?;
        let b = self.bufer(cuadro.destino)?;
        let forma =
            b.forma.ok_or_else(|| argumento(format!("el búfer {} no tiene forma de imagen", cuadro.destino)))?;
        let diez_bits = match forma.formato {
            Formato::Nv12 => false,
            Formato::P010 => true,
            _ => return Err(argumento("se decodifica hacia NV12 o P010")),
        };
        let destino = decodificador::Destino {
            bufer: cuadro.destino,
            direccion: b.bloque.direccion,
            bytes: b.bloque.largo,
            paso: b.paso,
            ancho: forma.ancho,
            alto: forma.alto,
            diez_bits,
        };
        let mut medio = medio(&mut self.gmc, &self.firmware, &self.pantallas.placa);
        self.video.decodificar(&mut medio, codec, cuadro.datos, destino, cuadro.referencias)
    }

    fn codificar(&mut self, codec: u32, cuadro: &Codificar) -> Result<u64, Fallo> {
        self.despierta()?;
        let b = self.bufer(cuadro.origen)?;
        let forma =
            b.forma.ok_or_else(|| argumento(format!("el búfer {} no tiene forma de imagen", cuadro.origen)))?;
        let imagen = video::Imagen {
            direccion: b.bloque.direccion,
            paso: b.paso,
            ancho: forma.ancho,
            alto: forma.alto,
            formato: forma.formato,
        };
        let mut medio = medio(&mut self.gmc, &self.firmware, &self.pantallas.placa);
        self.video.codificar(&mut medio, codec, cuadro, &imagen)
    }

    fn tomar_codificado(&mut self, codec: u32, trabajo: u64) -> Result<Codificado, Fallo> {
        self.video.tomar(codec, trabajo)
    }

    fn mapear(&mut self, cliente: u32, bufer: u32, direccion: u64, escribir: bool, ejecutar: bool) -> Result<(), Fallo> {
        let b = self.bufers.get_mut(&bufer).ok_or_else(|| argumento(format!("no existe el búfer {bufer}")))?;
        self.clientes.mapear(&mut self.gmc, cliente, bufer, &b.bloque, direccion, escribir, ejecutar)?;
        b.usos = b.usos.saturating_add(1);
        Ok(())
    }

    fn desmapear(&mut self, cliente: u32, direccion: u64) -> Result<(), Fallo> {
        self.esperar_cliente(cliente);
        let bufer = self.clientes.desmapear(&mut self.gmc, cliente, direccion)?;
        self.soltar_uso(bufer)
    }

    fn ordenar(&mut self, cliente: u32, motor: Motor, palabras: &[u32]) -> Result<u64, Fallo> {
        let cola = match motor {
            Motor::Copias => Cola::Copias,
            Motor::Graficos => Cola::Grafica,
            Motor::Computo => Cola::Computo,
        };
        if !self.motores.hay(cola) {
            return Err(Fallo::no_soportado("ese motor en este chip"));
        }
        let ocupada = self.ocupada();
        self.energia.antes_de_trabajar(&self.mmio, &mut self.pantallas.placa.ordenes.borrow_mut(), ocupada);
        self.clientes.ordenar(&mut self.gmc, &mut self.motores, cliente, cola, palabras)
    }

    fn dibujar(&mut self, cliente: u32, cuadro: &Cuadro) -> Result<u64, Fallo> {
        if !self.motores.hay(Cola::Grafica) {
            return Err(Fallo::no_soportado("el dibujo sin la cola gráfica en marcha"));
        }
        self.clientes.dibujar(&mut self.gmc, &mut self.motores, cliente, cuadro)
    }

    fn estado_trabajo(&mut self, trabajo: u64) -> Result<EstadoTrabajo, Fallo> {
        if let Some(estado) = self.video.estado(trabajo) {
            return estado;
        }
        self.recoger_trabajos();
        self.clientes.estado(trabajo)
    }

    fn esperar_trabajo(&mut self, trabajo: u64) -> Result<(), Fallo> {
        // Los de video se esperan al entregarlos.
        if let Some(estado) = self.video.estado(trabajo) {
            return estado.map(|_| ());
        }
        if let Some((cola, tanda)) = self.clientes.tanda_de(trabajo) {
            if let Err(f) = self.motores.esperar(&self.gmc, cola, tanda, cola.plazo_us()) {
                let hecho = self.recuperar(cola);
                return Err(Fallo::nuevo(f.causa, format!("{}; {hecho}", f.texto)));
            }
        }
        self.recoger_trabajos();
        match self.clientes.estado(trabajo)? {
            EstadoTrabajo::Terminado => Ok(()),
            EstadoTrabajo::Fallido(f) => Err(f),
            EstadoTrabajo::EnCurso => {
                Err(Fallo::nuevo(Causa::PlazoVencido, format!("el trabajo {trabajo} no tiene motor que lo termine")))
            }
        }
    }

    fn operar(&mut self, o: &Operacion2d) -> Result<u64, Fallo> {
        if matches!(o.que, Que2d::Mezclar { .. } | Que2d::Escalar { .. } | Que2d::Convertir) {
            return self.trazar(o);
        }
        let (destino, paso_destino) = self.zona(o.destino, &o.hasta)?;
        let mut tareas = Vec::new();
        match o.que {
            Que2d::Llenar { color } => {
                for y in 0..u64::from(o.hasta.alto) {
                    tareas.push(Tarea::Rellenar {
                        destino: destino + y * paso_destino,
                        valor: color,
                        bytes: u64::from(o.hasta.ancho) * 4,
                    });
                }
            }
            Que2d::Copiar => {
                let (origen, paso_origen) = self.zona(o.origen, &o.desde)?;
                if o.desde.ancho != o.hasta.ancho || o.desde.alto != o.hasta.alto {
                    return Err(argumento("copiar pide zonas del mismo tamaño"));
                }
                let se_pisan = o.origen == o.destino
                    && o.desde.x < o.hasta.x.saturating_add(o.hasta.ancho)
                    && o.hasta.x < o.desde.x.saturating_add(o.desde.ancho)
                    && o.desde.y < o.hasta.y.saturating_add(o.hasta.alto)
                    && o.hasta.y < o.desde.y.saturating_add(o.desde.alto);
                if se_pisan {
                    return Err(Fallo::no_soportado("copiar una zona sobre sí misma"));
                }
                for y in 0..u64::from(o.desde.alto) {
                    tareas.push(Tarea::Copiar {
                        origen: origen + y * paso_origen,
                        destino: destino + y * paso_destino,
                        bytes: u64::from(o.desde.ancho) * 4,
                    });
                }
            }
            Que2d::Mezclar { .. } | Que2d::Escalar { .. } | Que2d::Convertir => {
                return Err(Fallo::protocolo("esa operación va por la cola gráfica"));
            }
        }
        self.tras_la_ultima(Cola::Copias)?;
        self.gmc.vaciar_hdp();
        let c = self.motores.copias.as_mut().ok_or_else(|| Fallo::no_soportado("las operaciones 2D sin motor de copias"))?;
        match c.hacer(&self.gmc, tareas) {
            Ok(numero) => Ok(self.anotar_valla(Cola::Copias, numero)),
            Err(f) => {
                let hecho = self.recuperar(Cola::Copias);
                Err(Fallo::nuevo(f.causa, format!("{}; {hecho}", f.texto)))
            }
        }
    }

    fn esperar_valla(&mut self, motor: Option<Motor>, valla: u64, plazo_us: u64) -> Result<(), Fallo> {
        if motor.is_some_and(|m| m != Motor::Copias) {
            return Err(Fallo::no_soportado("las vallas de órdenes 2D en los motores de gráficos y cómputo"));
        }
        if valla >> 32 != self.epoca {
            return Err(Fallo::protocolo("la valla es de antes de reiniciar el motor: la operación pudo no hacerse"));
        }
        let numero = valla as u32;
        // Las operaciones terminan en orden: si la valla ya no está recordada,
        // esperar a la más vieja que la siga la cubre.
        let desde = |v: &&(u32, Cola, u32)| v.0.wrapping_sub(numero) < u32::MAX / 2;
        match self.vallas.iter().find(desde) {
            Some(&(_, cola, tanda)) => self.esperar_tanda(cola, tanda, plazo_us),
            None => Err(argumento(format!("la valla {valla:#x} no se ha dado"))),
        }
    }

    fn terminar(&mut self) -> Result<(), Fallo> {
        match self.vallas.back() {
            Some(&(_, cola, tanda)) => self.esperar_tanda(cola, tanda, cola.plazo_us()),
            None => Ok(()),
        }
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        let mut sucesos = core::mem::take(&mut self.pendientes);
        let (mmio, dce) = (self.mmio.clone(), self.pantallas.placa.dce);
        let entradas = self.ih.as_mut().map_or_else(Vec::new, |ih| ih.recoger(&mmio));
        let tuberias = self.chip.tuberias() as u32;
        for e in entradas {
            if e.fuente >= reg::IRQ_CRTC_PRIMERA && e.fuente < reg::IRQ_CRTC_PRIMERA + tuberias && e.dato == 0 {
                let crtc = (e.fuente - reg::IRQ_CRTC_PRIMERA) as u8;
                planos::confirmar_vsync(&mmio, dce, crtc);
                let instante = biblioteca::tiempo::monotonico();
                for (i, s) in self.pantallas.salidas.iter_mut().enumerate() {
                    let Some(a) = s.activa.as_mut().filter(|a| a.crtc == crtc) else { continue };
                    let conector = i as u32 + 1;
                    if a.avisar {
                        sucesos.push(Suceso::Vsync { conector, instante });
                    }
                    if let Some(marca) = a.marca.filter(|_| !planos::pendiente(&mmio, dce, crtc)) {
                        a.marca = None;
                        sucesos.push(Suceso::Entro { conector, marca, instante });
                        if !a.avisar {
                            planos::avisar_vsync(&mmio, dce, crtc, false);
                        }
                    }
                }
            } else if e.fuente == reg::IRQ_HPD && e.dato < 6 {
                let pata = e.dato as u8;
                salidas::rearmar_hpd(&mmio, dce, pata);
                for s in self.pantallas.salidas.iter_mut().filter(|s| s.camino.hpd == Some(pata)) {
                    s.edid = None;
                    s.sin_red = false;
                }
                sucesos.push(Suceso::Conectores);
            }
        }
        if let Some(v) = &self.vectores {
            if let Err(f) = v.confirmar(numero) {
                sucesos.push(Suceso::Aviso(format!("FALLO interrupción: {f}")));
            }
        }
        sucesos
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        if self.ausente || self.dormida.is_some() {
            return Vec::new();
        }
        if self.mmio.ausente(reg::CONFIG_MEMSIZE) && self.mmio.ausente(reg::MC_VM_FB_LOCATION) {
            self.ausente = true;
            return Vec::new();
        }
        self.recoger_trabajos();
        let mut sucesos = core::mem::take(&mut self.pendientes);
        let ahora = biblioteca::tiempo::monotonico();
        for cola in Cola::TODAS {
            let n = cola.numero();
            match (self.motores.atrasada(cola), self.atascada[n]) {
                (Some(tanda), Some((antes, desde))) if tanda == antes => {
                    if ahora.saturating_sub(desde) > cola.plazo_us() as i64 * 1000 {
                        self.atascada[n] = None;
                        sucesos.push(Suceso::Aviso(self.recuperar(cola)));
                        sucesos.push(Suceso::Recuperado { perdio_memoria: false });
                    }
                }
                (Some(tanda), _) => self.atascada[n] = Some((tanda, ahora)),
                (None, _) => self.atascada[n] = None,
            }
        }
        let ocupada = self.ocupada();
        let avisos = self.energia.vigilar(&self.mmio, &mut self.pantallas.placa.ordenes.borrow_mut(), ocupada);
        sucesos.extend(avisos.into_iter().map(Suceso::Aviso));
        // Los avisos de un concentrador no llegan por interrupción: se miran
        // una vez por segundo.
        if ahora.saturating_sub(self.concentradores_mirados) >= 1_000_000_000
            && self.pantallas.salidas.iter().any(|s| s.red.is_some())
            && self.mirar_concentradores()
        {
            sucesos.push(Suceso::Conectores);
        }
        // Sin interrupciones, el enchufe se sondea.
        if self.ih.is_none() {
            let cambio = (0..self.pantallas.salidas.len())
                .any(|i| self.pantallas.presente(i) != self.pantallas.salidas[i].conectado);
            if cambio {
                sucesos.push(Suceso::Conectores);
            }
        }
        sucesos
    }

    fn reiniciar(&mut self) -> Result<Vec<Suceso>, Fallo> {
        let mut hecho = Vec::new();
        for cola in Cola::TODAS {
            if self.motores.hay(cola) {
                hecho.push(self.recuperar(cola));
            }
        }
        self.energia.soltar_ventilador();
        hecho.extend(self.video.reiniciar(&mut medio(&mut self.gmc, &self.firmware, &self.pantallas.placa)));
        if let (Some(ih), Some(v)) = (self.ih.as_mut(), &self.vectores) {
            ih.encender(&self.mmio, self.gmc.perdida_bus(), !v.es_linea())?;
            hecho.push(String::from("anillo de interrupciones encendido de nuevo"));
        }
        for i in 0..self.pantallas.salidas.len() {
            let Some(a) = self.pantallas.salidas[i].activa.clone() else { continue };
            self.apagar_sonido(i);
            self.pantallas.apagar(i)?;
            self.pantallas.encender(i, a)?;
            self.copiar_cursor(i)?;
            hecho.push(format!("conector {} encendido de nuevo", i + 1));
        }
        Ok(alloc::vec![Suceso::Aviso(hecho.join("; ")), Suceso::Recuperado { perdio_memoria: false }])
    }

    fn fijar_perfil(&mut self, perfil: Perfil) -> Result<(), Fallo> {
        self.despierta()?;
        let ocupada = self.ocupada();
        let mut ordenes = self.pantallas.placa.ordenes.borrow_mut();
        self.energia.fijar(perfil, &self.mmio, &mut ordenes, &self.aparato, ocupada)
    }

    fn fijar_ventilador(&mut self, como: &Ventilacion) -> Result<(), Fallo> {
        self.despierta()?;
        self.energia.fijar_ventilador(como, &self.mmio)
    }

    fn limite_potencia(&mut self) -> Result<LimitePotencia, Fallo> {
        let (puesto, fabrica) = self.energia.limite_potencia(&self.pantallas.placa.ordenes.borrow())?;
        Ok(LimitePotencia { puesto, fabrica: Some(fabrica) })
    }

    fn fijar_limite_potencia(&mut self, vatios: u32) -> Result<(), Fallo> {
        self.despierta()?;
        let ocupada = self.ocupada();
        let mut ordenes = self.pantallas.placa.ordenes.borrow_mut();
        self.energia.fijar_limite_potencia(vatios, &self.mmio, &mut ordenes, ocupada)
    }

    fn rango_reloj(&mut self, reloj: Reloj) -> Result<(u32, u32), Fallo> {
        self.energia.rango_reloj(reloj, &self.pantallas.placa.ordenes.borrow())
    }

    fn fijar_reloj(&mut self, reloj: Reloj, minimo: u32, maximo: u32) -> Result<(), Fallo> {
        self.despierta()?;
        let ocupada = self.ocupada();
        let mut ordenes = self.pantallas.placa.ordenes.borrow_mut();
        self.energia.fijar_reloj(reloj, minimo, maximo, &self.mmio, &mut ordenes, ocupada)
    }

    fn medidas(&mut self) -> Medidas {
        let mut m = Medidas::default();
        if let Some(khz) = self.energia.reloj_del_motor() {
            m.relojes.push((String::from("motor"), khz));
        }
        if let Some(t) = energia::temperatura(&self.mmio, self.chip) {
            m.temperaturas.push((String::from("gráfica"), t));
        }
        let referencia = self.pantallas.placa.relojes.referencia_khz;
        if let Some(rpm) = energia::ventilador(&self.mmio, self.chip, referencia) {
            m.ventiladores.push((String::from("gráfica"), rpm));
        }
        if let Some(ciclo) = energia::ciclo_del_ventilador(&self.mmio, self.chip) {
            m.uso.push((String::from("ventilador"), ciclo * 10));
        }
        m
    }

    fn probar(&mut self, parte: Parte) -> Vec<Comprobacion> {
        let (nombre, pruebas): (&str, Vec<(String, Result<String, Fallo>)>) = match parte {
            Parte::Bios => {
                let atom = self.pantallas.placa.ordenes.borrow().nombre();
                ("atom", alloc::vec![(String::from("imagen"), Ok(format!("{atom}: {}", self.origen_del_bios)))])
            }
            Parte::Pantalla => {
                let mut pruebas = Vec::new();
                for conector in 1..=self.pantallas.salidas.len() as u32 {
                    if self.activa(conector as usize - 1).is_ok() {
                        let r = self.esperar_vsync(conector).map(|_| String::from("la tubería avanza"));
                        pruebas.push((format!("conector {conector}"), r));
                    }
                }
                ("pantalla", pruebas)
            }
            Parte::Motores => {
                let r = energia::temperatura(&self.mmio, self.chip)
                    .map(|t| format!("{} °C", t / 1000))
                    .ok_or_else(|| Fallo::protocolo("el sensor no da una temperatura creíble"));
                let mut pruebas = alloc::vec![(String::from("temperatura"), r)];
                if self.despierta().is_ok() {
                    pruebas.extend(
                        self.video.probar(&mut medio(&mut self.gmc, &self.firmware, &self.pantallas.placa)),
                    );
                }
                ("gráfica", pruebas)
            }
            Parte::Aceleracion => (
                "colas",
                alloc::vec![
                    ("relleno y copia".to_string(), self.probar_copias()),
                    ("espacio de un programa, copias".to_string(), self.probar_espacio(Cola::Copias)),
                    ("espacio de un programa, gráficos".to_string(), self.probar_espacio(Cola::Grafica)),
                    ("espacio de un programa, cómputo".to_string(), self.probar_espacio(Cola::Computo)),
                ],
            ),
            Parte::Dibujo => ("dibujo", alloc::vec![(String::from("textura por la cola gráfica"), self.probar_dibujo())]),
        };
        pruebas
            .into_iter()
            .map(|(prueba, resultado)| Comprobacion { parte: String::from(nombre), nombre: prueba, resultado })
            .collect()
    }
}
