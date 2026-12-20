//! El estado del servicio de sonido y su arranque: controladores pedidos al
//! administrador, códecs recorridos, salidas y entradas armadas.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use administrador::{Cliente as ClienteAparatos, EntradaAparato};
use biblioteca as nv;
use nv::energia::Oyente;
use nv::{Canal, Error, Puerto, eprintln};
use sonido::{EventoSalida, conexion, poner_texto};

use crate::codec::{Codec, Widget};
use crate::controlador::Controlador;
use crate::flujo::{FlujoHw, bit_profundidad};
use crate::hdmi::{self, Eld};
use crate::ruta::{self, Ruta, Sensor};

/// Clase y subclase PCI de un controlador de audio (multimedia, HD Audio).
pub const CLASE_MULTIMEDIA: u8 = 0x04;
pub const SUBCLASE_HDA: u8 = 0x03;
/// `true` si este servicio maneja el aparato: un controlador de audio HD Audio
/// que el administrador conoce. La usa el `anfitrion` para saber qué grupos de
/// aislamiento toca el servicio.
pub fn usa(e: &EntradaAparato) -> bool {
    e.clase == CLASE_MULTIMEDIA && e.subclase == SUBCLASE_HDA && !e.desconocido()
}

/// Volumen inicial de cada salida (0..=100): 0 dB como máximo y de ahí hacia abajo.
pub const VOLUMEN_INICIAL: u32 = 50;
/// Las conexiones con clientes usan claves desde aquí; las de los controladores van de 1 a 15.
pub const PRIMERA_CLAVE_CONEXION: u64 = 16;
/// La clave del evento de energía en el puerto (la 0 no la usa nada más).
pub const CLAVE_ENERGIA: u64 = 0;
/// El nombre con que el servicio se registra como oyente de energía.
const NOMBRE_ENERGIA: &str = "sonido";

/// Lo que se dice cuando el audio de HDMI/DP no tiene monitor ni ELD.
pub const SIN_VIDEO: &str = "Sin presencia ni ELD válido la GPU no le está anunciando monitor a este pin. El manejador de video está pausado (D-050) y la pantalla la dejó puesta el firmware: nada programó el bloque de audio de la GPU (ELD, reloj de muestras, paquetes de audio), así que el audio por HDMI/DP no puede sonar mientras no haya manejador de video.";

pub struct CodecSrv {
    pub ctl: usize,
    pub codec: Codec,
}

pub struct SalidaSrv {
    pub id: u32,
    pub ctl: usize,
    pub codec: usize,
    pub pin: u16,
    pub ruta: Ruta,
    pub tipo: u8,
    pub nombre: String,
    pub conexion: u8,
    pub sensor: Option<Sensor>,
    pub eld: Option<Eld>,
    pub volumen: u32,
    pub silencio: bool,
    /// Volumen efectivo en décimas de decibelio, si lo hay.
    pub decimas_db: Option<i32>,
    pub preparada: bool,
    pub etiqueta_aviso: Option<u8>,
    /// Por qué no se puede usar, o un aviso.
    pub aviso: String,
    pub utilizable: bool,
    pub flujo: Option<u32>,
}

pub struct EntradaSrv {
    pub ctl: usize,
    pub codec: usize,
    pub ruta: Ruta,
    pub nombre: String,
    pub conexion: u8,
    pub sensor: Option<Sensor>,
    pub armada: Result<(), String>,
    pub etiqueta_aviso: Option<u8>,
}

pub struct FlujoSrv {
    pub id: u32,
    pub salida: usize,
    pub ctl: usize,
    /// Clave de la conexión que lo abrió.
    pub dueno: u64,
    pub hw: FlujoHw,
}

pub struct Conexion {
    pub clave: u64,
    pub canal: Canal,
}

pub struct Servicio {
    pub puerto: Puerto,
    pub controladores: Vec<Controlador>,
    pub codecs: Vec<CodecSrv>,
    pub salidas: Vec<SalidaSrv>,
    pub entradas: Vec<EntradaSrv>,
    pub flujos: Vec<FlujoSrv>,
    pub conexiones: Vec<Conexion>,
    pub suscriptores: Vec<Canal>,
    pub siguiente_flujo: u32,
    pub siguiente_clave: u64,
    /// Todo lo que no salió bien al arrancar, completo.
    pub fallos: Vec<String>,
    /// Controladores que el administrador listó y qué pasó con cada uno.
    pub candidatos: Vec<String>,
    /// Los eventos de energía de este proceso (`biblioteca::energia`); `None`
    /// si el proceso no recibió el recurso de energía.
    pub energia: Option<Oyente>,
    /// Entre `SUSPENDIENDO` y `REANUDADO`: el servicio no toca el hardware.
    pub en_reposo: bool,
    /// Lo que pasó con la energía (SUSPENDIENDO y REANUDADO), del más viejo al más nuevo.
    pub registro_energia: Vec<String>,
}

fn mostrar(fallos: &mut Vec<String>, texto: String) {
    eprintln!("sonido: {}", texto);
    fallos.push(texto);
}

impl Servicio {
    /// Arranca: pide al administrador cada controlador HDA y arma todo lo que se pueda.
    pub fn iniciar(admin: ClienteAparatos, canal: Canal) -> Result<Servicio, (&'static str, Error)> {
        let puerto = Puerto::crear().map_err(|e| ("PuertoCrear", e))?;
        let mut s = Servicio {
            puerto,
            controladores: Vec::new(),
            codecs: Vec::new(),
            salidas: Vec::new(),
            entradas: Vec::new(),
            flujos: Vec::new(),
            conexiones: Vec::new(),
            suscriptores: Vec::new(),
            siguiente_flujo: 1,
            siguiente_clave: PRIMERA_CLAVE_CONEXION,
            fallos: Vec::new(),
            candidatos: Vec::new(),
            energia: None,
            en_reposo: false,
            registro_energia: Vec::new(),
        };
        s.energia = s.oyente_de_energia();
        s.agregar_conexion(canal).map_err(|e| ("PuertoObservar", e))?;
        s.tomar_controladores(&admin);
        let oye = s.energia.is_some();
        for c in s.controladores.iter_mut() {
            c.oye_energia = oye;
        }
        for i in 0..s.controladores.len() {
            s.recorrer_codecs(i);
        }
        for i in 0..s.codecs.len() {
            s.armar_rutas(i);
        }
        for c in s.controladores.iter_mut() {
            c.habilitar_interrupciones();
        }
        Ok(s)
    }

    /// Se suscribe a los eventos de energía y los observa en el puerto. Sin
    /// recurso de energía (el proceso no lo recibió) o sin poder observarlo, el
    /// servicio corre igual y lo dice: no sabrá cuándo reanudar.
    fn oyente_de_energia(&mut self) -> Option<Oyente> {
        use nv::interfaz::{modo_espera, senales};
        match nv::energia::oyente(NOMBRE_ENERGIA) {
            Ok(o) => match self.puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
                Ok(()) => Some(o),
                Err(e) => {
                    let t = format!("no se pudo observar los eventos de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e);
                    mostrar(&mut self.fallos, t);
                    None
                }
            },
            Err(Error::NoEncontrado) => {
                let t = String::from("el proceso no tiene el recurso de energía: no recibe SUSPENDIENDO ni REANUDADO y no volverá a tomar los controladores tras dormir o hibernar");
                mostrar(&mut self.fallos, t);
                None
            }
            Err(e) => {
                let t = format!("no se pudo crear su oyente de energía: {} ({:?}); no sabrá cuándo reanudar", e.nombre(), e);
                mostrar(&mut self.fallos, t);
                None
            }
        }
    }

    pub fn agregar_conexion(&mut self, canal: Canal) -> Result<(), Error> {
        use nv::interfaz::{modo_espera, senales};
        let clave = self.siguiente_clave;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_clave += 1;
        self.conexiones.push(Conexion { clave, canal });
        Ok(())
    }

    // --- Controladores ------------------------------------------------------------------------

    fn tomar_controladores(&mut self, admin: &ClienteAparatos) {
        let lista: Vec<EntradaAparato> = match admin.listar() {
            Ok((l, _)) => l,
            Err(e) => {
                let t = format!("el administrador de aparatos no dio su lista: {:?} ({})", e, e.nombre());
                mostrar(&mut self.fallos, t);
                return;
            }
        };
        let hda: Vec<&EntradaAparato> =
            lista.iter().filter(|e| usa(e)).collect();
        if hda.is_empty() {
            let t = format!("el administrador no lista ningún controlador de audio (clase {:#04x}, subclase {:#04x}) entre sus {} aparatos", CLASE_MULTIMEDIA, SUBCLASE_HDA, lista.len());
            mostrar(&mut self.fallos, t);
        }
        for e in hda {
            let nombre = String::from(e.nombre());
            let ids = (e.fabricante, e.aparato);
            if e.retirado() {
                let t = format!("{} ({:04x}:{:04x}, {}): retirado, no se toma", nombre, ids.0, ids.1, e.ruta());
                self.candidatos.push(t.clone());
                mostrar(&mut self.fallos, t);
                continue;
            }
            if self.controladores.len() >= 15 {
                let t = format!("{}: ya hay 15 controladores; este no se toma", nombre);
                self.candidatos.push(t.clone());
                mostrar(&mut self.fallos, t);
                continue;
            }
            let aparato = match admin.obtener(&nombre) {
                Ok(a) => a,
                Err(err) => {
                    let t = format!(
                        "{} ({:04x}:{:04x}, {}): el administrador no lo entregó: {:?} ({})",
                        nombre, ids.0, ids.1, e.ruta(), err, err.nombre()
                    );
                    self.candidatos.push(t.clone());
                    mostrar(&mut self.fallos, t);
                    continue;
                }
            };
            let indice = self.controladores.len();
            match Controlador::abrir(aparato, indice as u8, &nombre, e.ruta(), e.direccion, ids, &self.puerto, 1 + indice as u64) {
                Ok(c) => {
                    self.candidatos.push(format!("{} ({:04x}:{:04x}, {}): tomado como controlador {}", nombre, ids.0, ids.1, e.ruta(), indice));
                    self.controladores.push(c);
                }
                Err(f) => {
                    let t = format!("{} ({:04x}:{:04x}, {}): no se pudo abrir: {}", nombre, ids.0, ids.1, e.ruta(), f);
                    self.candidatos.push(t.clone());
                    mostrar(&mut self.fallos, t);
                }
            }
        }
    }

    fn recorrer_codecs(&mut self, i: usize) {
        self.controladores[i].probar_comandos();
        let presentes = self.controladores[i].codecs;
        if presentes == 0 {
            let t = format!("{}: STATESTS = 0: ningún códec respondió al reinicio en 150 ms", self.controladores[i].nombre);
            mostrar(&mut self.fallos, t);
        }
        for direccion in 0..15u8 {
            if presentes & (1 << direccion) == 0 {
                continue;
            }
            match Codec::recorrer(&mut self.controladores[i], direccion) {
                Ok(c) => {
                    for a in &c.avisos {
                        let t = format!("{} códec {}: {}", self.controladores[i].nombre, direccion, a);
                        mostrar(&mut self.fallos, t);
                    }
                    self.codecs.push(CodecSrv { ctl: i, codec: c });
                }
                Err(f) => {
                    let t = format!("{} códec {}: no se pudo recorrer: {}", self.controladores[i].nombre, direccion, f);
                    mostrar(&mut self.fallos, t);
                }
            }
        }
    }

    // --- Rutas ------------------------------------------------------------------------------------

    fn armar_rutas(&mut self, ic: usize) {
        let ctl_i = self.codecs[ic].ctl;
        let rutas_salida = ruta::rutas_de_salida(&self.codecs[ic].codec);
        let rutas_entrada = ruta::rutas_de_entrada(&self.codecs[ic].codec);
        let mut etiqueta: u8 = 1;
        for r in rutas_salida {
            let (codec, ctl) = (&self.codecs[ic].codec, &mut self.controladores[ctl_i]);
            let Some(w) = codec.widget(r.pin) else { continue };
            let Some(pin) = &w.pin else { continue };
            let nombre = format!("{}: {}", ctl.nombre, ruta::nombre_pin(r.pin, pin));
            let medida = medir_pin(ctl, codec, w);
            let armado = ruta::armar_aviso(ctl, codec.direccion, w, etiqueta);
            let con_aviso = match armado {
                Ok(true) => Some(etiqueta),
                Ok(false) => None,
                Err(f) => {
                    let t = format!("{} ({}): no se pudo pedir aviso por respuesta no solicitada: {}", ctl.nombre, w.nid, f);
                    mostrar(&mut self.fallos, t);
                    None
                }
            };
            if con_aviso.is_some() {
                etiqueta = if etiqueta >= 0x3f { 1 } else { etiqueta + 1 };
            }
            let id = self.salidas.len() as u32;
            let mut s = SalidaSrv {
                id,
                ctl: ctl_i,
                codec: ic,
                pin: r.pin,
                tipo: ruta::tipo_de_pin(pin),
                ruta: r,
                nombre,
                conexion: medida.conexion,
                sensor: medida.sensor,
                eld: medida.eld,
                volumen: VOLUMEN_INICIAL,
                silencio: false,
                decimas_db: None,
                preparada: false,
                etiqueta_aviso: con_aviso,
                aviso: medida.aviso,
                utilizable: true,
                flujo: None,
            };
            s.utilizable = !(pin.es_hdmi_dp() && s.conexion != conexion::CONECTADA);
            if s.conexion == conexion::CONECTADA || s.conexion == conexion::FIJA {
                match ruta::preparar_salida(ctl, codec, &s.ruta, s.volumen, s.silencio) {
                    Ok(db) => {
                        s.decimas_db = db;
                        s.preparada = true;
                    }
                    Err(f) => {
                        let t = format!("{}: no se pudo armar la ruta de salida: {}", s.nombre, f);
                        mostrar(&mut self.fallos, t);
                        s.aviso = format!("{}{}no se pudo armar la ruta: {}", s.aviso, if s.aviso.is_empty() { "" } else { " · " }, f);
                    }
                }
            }
            self.salidas.push(s);
        }
        for r in rutas_entrada {
            let (codec, ctl) = (&self.codecs[ic].codec, &mut self.controladores[ctl_i]);
            let Some(w) = codec.widget(r.pin) else { continue };
            let Some(pin) = &w.pin else { continue };
            let nombre = format!("{}: {}", ctl.nombre, ruta::nombre_pin(r.pin, pin));
            let medida = medir_pin(ctl, codec, w);
            let con_aviso = match ruta::armar_aviso(ctl, codec.direccion, w, etiqueta) {
                Ok(true) => {
                    let e = etiqueta;
                    etiqueta = if etiqueta >= 0x3f { 1 } else { etiqueta + 1 };
                    Some(e)
                }
                _ => None,
            };
            let armada = if medida.conexion == conexion::DESCONECTADA {
                Ok(())
            } else {
                ruta::preparar_entrada(ctl, codec, &r).map_err(|f| f.to_string())
            };
            if let Err(t) = &armada {
                let t = format!("{}: no se pudo armar la ruta de entrada: {}", nombre, t);
                mostrar(&mut self.fallos, t);
            }
            self.entradas.push(EntradaSrv {
                ctl: ctl_i,
                codec: ic,
                ruta: r,
                nombre,
                conexion: medida.conexion,
                sensor: medida.sensor,
                armada,
                etiqueta_aviso: con_aviso,
            });
        }
    }

    // --- Lo que ve un cliente -----------------------------------------------------------------

    pub fn salida_info(&self, s: &SalidaSrv) -> sonido::Salida {
        let codec = &self.codecs[s.codec].codec;
        let conv = codec.widget(s.ruta.conversor);
        let mut info = sonido::Salida {
            id: s.id,
            controlador: s.ctl as u8,
            codec: codec.direccion,
            nid: s.pin,
            tipo: s.tipo,
            conexion: s.conexion,
            utilizable: u8::from(s.utilizable),
            volumen: s.volumen as u8,
            silencio: u8::from(s.silencio),
            en_uso: u8::from(s.flujo.is_some()),
            ..sonido::Salida::default()
        };
        if let Some(w) = conv {
            info.canales_max = w.canales().min(16) as u8;
            if let Some(c) = &w.conversor {
                info.frecuencias = c.frecuencias;
                info.profundidades = c.profundidades;
            }
        }
        if let Some(e) = &s.eld {
            info.canales_max = info.canales_max.min(e.canales_pcm_max());
            if let Some(p) = e.sads.iter().find(|x| x.formato == 1) {
                // ELD: bits 0..6 = 32, 44,1, 48, 88,2, 96, 176,4, 192 kHz → índices 4..10.
                let mut f = 0u32;
                for k in 0..7 {
                    if p.frecuencias & (1 << k) != 0 {
                        f |= 1 << (4 + k);
                    }
                }
                info.frecuencias &= f;
                let mut b = 0u32;
                for (k, bits) in [(0, 16), (1, 20), (2, 24)] {
                    if p.detalle & (1 << k) != 0
                        && let Some(n) = bit_profundidad(bits)
                    {
                        b |= 1 << n;
                    }
                }
                if b & (1 << 3) != 0
                    && let Some(n) = bit_profundidad(32)
                {
                    b |= 1 << n;
                }
                info.profundidades &= b;
            }
        }
        poner_texto(&mut info.nombre, &s.nombre);
        poner_texto(&mut info.aviso, &s.aviso);
        info
    }

    pub fn evento(&self, s: &SalidaSrv, anterior: u8) -> EventoSalida {
        let mut e = EventoSalida { salida: s.id, conexion_anterior: anterior, conexion: s.conexion, ..EventoSalida::default() };
        poner_texto(&mut e.nombre, &s.nombre);
        e
    }

    /// Cierra todo lo de una conexión que se fue.
    pub fn cerrar_flujos_de(&mut self, clave: u64) {
        let ids: Vec<u32> = self.flujos.iter().filter(|f| f.dueno == clave).map(|f| f.id).collect();
        for id in ids {
            let _ = self.cerrar_flujo(id);
        }
    }
}

/// Lo que dijo un pin de salida o de entrada.
pub struct Medida {
    pub conexion: u8,
    pub sensor: Option<Sensor>,
    pub eld: Option<Eld>,
    pub aviso: String,
}

/// Pregunta al pin si hay algo conectado y, en HDMI/DP, lee su ELD.
pub fn medir_pin(ctl: &mut Controlador, codec: &Codec, w: &Widget) -> Medida {
    let Some(pin) = &w.pin else {
        return Medida { conexion: conexion::NO_DETECTABLE, sensor: None, eld: None, aviso: String::new() };
    };
    let mut aviso = String::new();
    let sensor = match ruta::leer_sensor(ctl, codec.direccion, w) {
        Ok(s) => Some(s),
        Err(f) => {
            aviso = format!("no se pudo leer el sensor del pin {:#04x}: {}", w.nid, f);
            None
        }
    };
    let conexion = ruta::conexion_de(pin, sensor.as_ref());
    let mut eld = None;
    if pin.es_hdmi_dp() {
        match &sensor {
            Some(s) if s.eld_valido => match hdmi::leer_eld(ctl, codec.direccion, w.nid) {
                Ok(e) => {
                    if e.is_none() {
                        aviso = format!("el sensor del pin {:#04x} dice ELD válido ({:#010x}) pero la lectura del ELD no trajo ningún dato", w.nid, s.crudo);
                    }
                    eld = e;
                }
                Err(f) => aviso = format!("no se pudo leer el ELD del pin {:#04x}: {}", w.nid, f),
            },
            Some(s) => {
                aviso = format!(
                    "pin {:#04x}: sensor {:#010x} (presencia {}, ELD válido {}). {}",
                    w.nid,
                    s.crudo,
                    u8::from(s.presente),
                    u8::from(s.eld_valido),
                    SIN_VIDEO
                );
            }
            None => {}
        }
    }
    Medida { conexion, sensor, eld, aviso }
}
