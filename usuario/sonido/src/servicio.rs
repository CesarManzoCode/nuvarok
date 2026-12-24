//! El estado del servicio de sonido y su arranque: controladores pedidos al
//! administrador, códecs recorridos, salidas y entradas armadas; volver a
//! preguntar a los pines (por aviso o por `REVISAR`) y cuál salida es la
//! predeterminada.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use administrador::{Cliente as ClienteAparatos, EntradaAparato, bytes_de};
use biblioteca as nv;
use nv::energia::Oyente;
use nv::{Canal, Error, Puerto, eprintln};
use sonido::{EventoSalida, conexion, poner_texto, tipo_entrada, tipo_salida};

use crate::amd;
use crate::captura::{LectorSrv, MotorCaptura};
use crate::codec::{Codec, InfoPin, Widget};
use crate::controlador::Controlador;
use crate::fallo::Fallo;
use crate::hdmi::{self, Eld};
use crate::mezcla::{FlujoSrv, Mezcla};
use crate::registros::*;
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
/// Lugar en el canal de un suscriptor con avisos pendientes: solo despierta.
pub const CLAVE_SALIDA: u64 = 1 << 30;
/// La clave del evento de energía en el puerto (la 0 no la usa nada más).
pub const CLAVE_ENERGIA: u64 = 0;
/// El nombre con que el servicio se registra como oyente de energía.
const NOMBRE_ENERGIA: &str = "sonido";

/// Lo que se dice de un pin HDMI/DP sin presencia.
pub const SIN_PRESENCIA: &str = "Sin presencia: la gráfica no anuncia audio en este pin. El audio de HDMI/DP lo enciende el servicio de video al fijar un modo en un monitor con audio; después llega el aviso del pin o se pide REVISAR.";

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
    /// `tipo_entrada::*`.
    pub tipo: u8,
    pub volumen: u32,
}

/// Lo que puede el aparato detrás de una salida, ya recortado por el monitor.
#[derive(Clone, Copy, Default)]
pub struct Capacidades {
    pub canales: u32,
    pub frecuencias: u32,
    pub profundidades: u32,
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
    /// Los flujos de salida de los clientes.
    pub flujos: Vec<FlujoSrv>,
    /// Un flujo del controlador por salida que está mezclando.
    pub mezclas: Vec<Mezcla>,
    /// Los flujos de captura de los clientes.
    pub lectores: Vec<LectorSrv>,
    /// Un flujo del controlador por entrada que está capturando.
    pub capturas: Vec<MotorCaptura>,
    /// La salida a la que van los flujos de `PREDETERMINADA`.
    pub predeterminada: Option<usize>,
    pub conexiones: Vec<Conexion>,
    pub suscriptores: Vec<nv::canal::Buzon>,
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
            mezclas: Vec::new(),
            lectores: Vec::new(),
            capturas: Vec::new(),
            predeterminada: None,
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
        s.predeterminada = s.elegir_predeterminada();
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
            if presentes & (1 << direccion) != 0 {
                self.recorrer_codec(i, direccion);
            }
        }
    }

    fn recorrer_codec(&mut self, i: usize, direccion: u8) {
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

    pub fn anotar_fallo(&mut self, texto: String) {
        mostrar(&mut self.fallos, texto);
    }

    // --- Rutas ------------------------------------------------------------------------------------

    /// La siguiente etiqueta de aviso libre del códec `ic`.
    fn etiqueta_libre(&self, ic: usize) -> u8 {
        let usadas = self
            .salidas
            .iter()
            .filter(|s| s.codec == ic)
            .filter_map(|s| s.etiqueta_aviso)
            .chain(self.entradas.iter().filter(|e| e.codec == ic).filter_map(|e| e.etiqueta_aviso));
        (usadas.max().unwrap_or(0) % 0x3f) + 1
    }

    /// Pide el aviso de presencia de un pin, si lo sabe dar.
    fn pedir_aviso(&mut self, ic: usize, pin: u16) -> Option<u8> {
        let etiqueta = self.etiqueta_libre(ic);
        let ci = self.codecs[ic].ctl;
        let (codec, ctl) = (&self.codecs[ic].codec, &mut self.controladores[ci]);
        let w = codec.widget(pin)?;
        match ruta::armar_aviso(ctl, codec.direccion, w, etiqueta) {
            Ok(true) => Some(etiqueta),
            Ok(false) => None,
            Err(f) => {
                let t = format!("{} (pin {:#04x}): no se pudo pedir aviso por respuesta no solicitada: {}", ctl.nombre, pin, f);
                mostrar(&mut self.fallos, t);
                None
            }
        }
    }

    /// Arma las salidas y entradas del códec `ic` que todavía no estén (al
    /// arrancar, todas; después, las que aparezcan). Devuelve cuántas salidas
    /// agregó.
    fn armar_rutas(&mut self, ic: usize) -> u32 {
        let ci = self.codecs[ic].ctl;
        let rutas_salida = ruta::rutas_de_salida(&self.codecs[ic].codec);
        let rutas_entrada = ruta::rutas_de_entrada(&self.codecs[ic].codec);
        let mut nuevas = 0;
        for r in rutas_salida {
            if self.salidas.iter().any(|s| s.codec == ic && s.pin == r.pin) {
                continue;
            }
            let Some((nombre, tipo)) = self.nombre_y_pin(ic, r.pin).map(|(n, p)| (n, ruta::tipo_de_pin(&p))) else { continue };
            let etiqueta_aviso = self.pedir_aviso(ic, r.pin);
            let id = self.salidas.len() as u32;
            self.salidas.push(SalidaSrv {
                id,
                ctl: ci,
                codec: ic,
                pin: r.pin,
                tipo,
                ruta: r,
                nombre,
                conexion: conexion::DESCONECTADA,
                sensor: None,
                eld: None,
                volumen: VOLUMEN_INICIAL,
                silencio: false,
                decimas_db: None,
                preparada: false,
                etiqueta_aviso,
                aviso: String::new(),
                utilizable: false,
            });
            self.medir_salida(id as usize);
            nuevas += 1;
        }
        for r in rutas_entrada {
            if self.entradas.iter().any(|e| e.codec == ic && e.ruta.pin == r.pin) {
                continue;
            }
            let Some((nombre, pin)) = self.nombre_y_pin(ic, r.pin) else { continue };
            let etiqueta_aviso = self.pedir_aviso(ic, r.pin);
            let volumen = ruta::volumen_de_captura_inicial(&self.codecs[ic].codec, &r);
            self.entradas.push(EntradaSrv {
                ctl: ci,
                codec: ic,
                ruta: r,
                nombre,
                conexion: conexion::DESCONECTADA,
                sensor: None,
                armada: Ok(()),
                etiqueta_aviso,
                tipo: match pin.dispositivo() {
                    0xa => tipo_entrada::MICROFONO,
                    0x3 | 0x8 | 0x9 => tipo_entrada::LINEA,
                    0xc | 0xd => tipo_entrada::DIGITAL,
                    _ => tipo_entrada::OTRA,
                },
                volumen,
            });
            self.medir_entrada(self.entradas.len() - 1);
        }
        nuevas
    }

    fn nombre_y_pin(&self, ic: usize, nid: u16) -> Option<(String, InfoPin)> {
        let pin = self.codecs[ic].codec.widget(nid)?.pin.clone()?;
        let ctl = &self.controladores[self.codecs[ic].ctl];
        Some((format!("{}: {}", ctl.nombre, ruta::nombre_pin(nid, &pin)), pin))
    }

    // --- Volver a preguntar a los pines -----------------------------------------------------------

    /// Mide la salida `si` y deja su estado al día. Devuelve la conexión que
    /// tenía si cambió algo que un cliente ve.
    pub fn medir_salida(&mut self, si: usize) -> Option<u8> {
        let (ci, ic, pin) = {
            let s = &self.salidas[si];
            (s.ctl, s.codec, s.pin)
        };
        let (codec, ctl) = (&self.codecs[ic].codec, &mut self.controladores[ci]);
        let w = codec.widget(pin)?;
        let m = medir_pin(ctl, codec, w);
        let es_hdmi = w.pin.as_ref().is_some_and(|p| p.es_hdmi_dp());
        let s = &mut self.salidas[si];
        let anterior = s.conexion;
        let antes_utilizable = s.utilizable;
        s.utilizable = !es_hdmi || (m.conexion == conexion::CONECTADA && m.eld.is_some());
        s.conexion = m.conexion;
        s.sensor = m.sensor;
        s.eld = m.eld;
        s.aviso = m.aviso;
        if !s.preparada && (s.conexion == conexion::CONECTADA || s.conexion == conexion::FIJA) {
            match ruta::preparar_salida(ctl, codec, &s.ruta, s.volumen, s.silencio) {
                Ok(db) => {
                    s.decimas_db = db;
                    s.preparada = true;
                }
                Err(f) => {
                    let t = format!("{}: no se pudo armar la ruta de salida: {}", s.nombre, f);
                    s.aviso = format!("{}{}no se pudo armar la ruta: {}", s.aviso, if s.aviso.is_empty() { "" } else { " · " }, f);
                    mostrar(&mut self.fallos, t);
                }
            }
        }
        let s = &self.salidas[si];
        (s.conexion != anterior || s.utilizable != antes_utilizable).then_some(anterior)
    }

    /// Mide la entrada `ei`. Devuelve si cambió su conexión.
    pub fn medir_entrada(&mut self, ei: usize) -> bool {
        let (ci, ic, pin) = {
            let e = &self.entradas[ei];
            (e.ctl, e.codec, e.ruta.pin)
        };
        let (codec, ctl) = (&self.codecs[ic].codec, &mut self.controladores[ci]);
        let Some(w) = codec.widget(pin) else { return false };
        let m = medir_pin(ctl, codec, w);
        let e = &mut self.entradas[ei];
        let cambio = e.conexion != m.conexion;
        e.conexion = m.conexion;
        e.sensor = m.sensor;
        // Armar una entrada silencia las otras de su mezclador: solo se hace
        // al conectarse, y nunca mientras otra está capturando.
        if cambio && m.conexion != conexion::DESCONECTADA && self.capturas.is_empty() {
            e.armada = ruta::preparar_entrada(ctl, codec, &e.ruta).map_err(|f| f.to_string());
            if let Err(t) = &e.armada {
                let t = format!("{}: no se pudo armar la ruta de entrada: {}", e.nombre, t);
                mostrar(&mut self.fallos, t);
            }
        }
        cambio
    }

    /// El códec da su configuración de pin una vez; la de los de HDMI/DP la
    /// pone la gráfica y puede cambiar cuando el video enciende el audio.
    fn releer_pines_digitales(&mut self, ic: usize) -> Result<(), Fallo> {
        let ci = self.codecs[ic].ctl;
        let ctl = &mut self.controladores[ci];
        let codec = &mut self.codecs[ic].codec;
        let d = codec.direccion;
        for w in codec.widgets.iter_mut() {
            let Some(pin) = &mut w.pin else { continue };
            if pin.es_hdmi_dp() {
                pin.config = ctl.v12(d, w.nid, V_LEER_CONFIG_PREDETERMINADA, 0)?;
            }
        }
        Ok(())
    }

    /// `REVISAR`: recorre los códecs que hayan aparecido, vuelve a leer la
    /// configuración de los pines HDMI/DP, arma las salidas nuevas y mide cada
    /// pin. Devuelve cuántos cambios vio.
    pub fn revisar(&mut self) -> Result<u32, Fallo> {
        let mut cambios = 0;
        for i in 0..self.controladores.len() {
            for direccion in 0..15u8 {
                let presente = self.controladores[i].codecs & (1 << direccion) != 0;
                if presente && !self.codecs.iter().any(|c| c.ctl == i && c.codec.direccion == direccion) {
                    self.recorrer_codec(i, direccion);
                }
            }
        }
        let salidas_antes = self.salidas.len();
        for ic in 0..self.codecs.len() {
            self.releer_pines_digitales(ic).map_err(|f| f.en("releer la configuración de los pines HDMI/DP"))?;
            cambios += self.armar_rutas(ic);
        }
        let mut eventos = Vec::new();
        for si in 0..salidas_antes {
            if let Some(anterior) = self.medir_salida(si) {
                eventos.push((si, anterior));
                cambios += 1;
            }
        }
        for si in salidas_antes..self.salidas.len() {
            eventos.push((si, conexion::DESCONECTADA));
        }
        for ei in 0..self.entradas.len() {
            cambios += u32::from(self.medir_entrada(ei));
        }
        self.avisar_cambios(eventos);
        Ok(cambios)
    }

    /// Actualiza la predeterminada, mueve los flujos que la siguen y avisa a
    /// los suscriptores.
    pub fn avisar_cambios(&mut self, mut eventos: Vec<(usize, u8)>) {
        let nueva = self.elegir_predeterminada();
        if nueva != self.predeterminada {
            self.predeterminada = nueva;
            self.seguir_predeterminada();
            if let Some(si) = nueva
                && !eventos.iter().any(|e| e.0 == si)
            {
                eventos.push((si, self.salidas[si].conexion));
            }
        }
        for (si, anterior) in eventos {
            let aviso = self.evento(&self.salidas[si], anterior);
            self.suscriptores.retain_mut(|c| c.enviar(bytes_de(&aviso)).is_ok());
        }
    }

    /// La salida preferida: audífonos conectados, altavoz fijo, salida de
    /// línea conectada, HDMI/DP, S/PDIF, otra conectada y, si no hay nada
    /// conectado, la primera que se pueda usar.
    fn elegir_predeterminada(&self) -> Option<usize> {
        self.salidas
            .iter()
            .enumerate()
            .filter(|(_, s)| s.utilizable)
            .min_by_key(|(_, s)| {
                if s.conexion != conexion::CONECTADA && s.conexion != conexion::FIJA {
                    return 6;
                }
                match s.tipo {
                    tipo_salida::AUDIFONOS => 0,
                    tipo_salida::ALTAVOZ => 1,
                    tipo_salida::LINEA => 2,
                    tipo_salida::HDMI | tipo_salida::DISPLAYPORT => 3,
                    tipo_salida::SPDIF => 4,
                    _ => 5,
                }
            })
            .map(|(i, _)| i)
    }

    // --- Lo que ve un cliente -----------------------------------------------------------------

    pub fn capacidades(&self, s: &SalidaSrv) -> Capacidades {
        let codec = &self.codecs[s.codec].codec;
        let mut c = Capacidades::default();
        if let Some(w) = codec.widget(s.ruta.conversor) {
            c.canales = w.canales().min(16);
            if let Some(v) = &w.conversor {
                c.frecuencias = v.frecuencias;
                c.profundidades = v.profundidades;
            }
            // Los conversores digitales de AMD declaran menos de lo que
            // aceptan: 8 canales, de 32 a 192 kHz y hasta 24 bits.
            if amd::es_amd(codec) && w.es_digital() {
                c.canales = 8;
                c.frecuencias |= 0x7f << 4;
                c.profundidades |= 0x0e;
            }
        }
        if s.tipo == tipo_salida::HDMI || s.tipo == tipo_salida::DISPLAYPORT {
            let eld = s.eld.clone().unwrap_or_default();
            c.canales = c.canales.min(u32::from(eld.canales_pcm_max()));
            c.frecuencias &= eld.frecuencias(2);
            c.profundidades &= eld.profundidades();
        }
        c
    }

    pub fn salida_info(&self, s: &SalidaSrv) -> sonido::Salida {
        let caps = self.capacidades(s);
        let mut info = sonido::Salida {
            id: s.id,
            controlador: s.ctl as u8,
            codec: self.codecs[s.codec].codec.direccion,
            nid: s.pin,
            tipo: s.tipo,
            conexion: s.conexion,
            utilizable: u8::from(s.utilizable),
            canales_max: caps.canales as u8,
            frecuencias: caps.frecuencias,
            profundidades: caps.profundidades,
            volumen: s.volumen as u8,
            silencio: u8::from(s.silencio),
            en_uso: u8::from(self.flujos.iter().any(|f| f.salida == s.id as usize)),
            predeterminada: u8::from(self.predeterminada == Some(s.id as usize)),
            ..sonido::Salida::default()
        };
        poner_texto(&mut info.nombre, &s.nombre);
        poner_texto(&mut info.aviso, &s.aviso);
        info
    }

    pub fn entrada_info(&self, i: usize) -> sonido::Entrada {
        let e = &self.entradas[i];
        let codec = &self.codecs[e.codec].codec;
        let mut info = sonido::Entrada {
            id: i as u32,
            controlador: e.ctl as u8,
            codec: codec.direccion,
            nid: e.ruta.pin,
            tipo: e.tipo,
            conexion: e.conexion,
            volumen: e.volumen as u8,
            en_uso: u8::from(self.lectores.iter().any(|l| l.entrada == i)),
            ..sonido::Entrada::default()
        };
        if let Some(w) = codec.widget(e.ruta.conversor)
            && let Some(c) = &w.conversor
        {
            info.utilizable = u8::from(e.armada.is_ok());
            info.canales_max = w.canales().min(2) as u8;
            info.frecuencias = c.frecuencias;
            info.profundidades = c.profundidades;
        }
        poner_texto(&mut info.nombre, &e.nombre);
        info
    }

    pub fn evento(&self, s: &SalidaSrv, anterior: u8) -> EventoSalida {
        let mut e = EventoSalida {
            salida: s.id,
            conexion_anterior: anterior,
            conexion: s.conexion,
            predeterminada: u16::from(self.predeterminada == Some(s.id as usize)),
            ..EventoSalida::default()
        };
        poner_texto(&mut e.nombre, &s.nombre);
        e
    }

    /// Cierra todo lo de una conexión que se fue.
    pub fn cerrar_flujos_de(&mut self, clave: u64) {
        self.flujos.retain(|f| f.dueno != clave);
        self.lectores.retain(|l| l.dueno != clave);
        if !self.en_reposo
            && let Err(e) = self.soltar_mezclas_vacias().and(self.soltar_capturas_vacias())
        {
            self.anotar_fallo(format!("al cerrar los flujos de un cliente que se fue: {}", e));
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
    // Los códecs de AMD no dan el ELD ni el bit que lo anuncia: sus verbos.
    let de_amd = amd::es_amd(codec);
    let conexion = ruta::conexion_de(pin, sensor.as_ref(), de_amd);
    let mut eld = None;
    if pin.es_hdmi_dp() {
        match &sensor {
            Some(s) if !s.presente => aviso = format!("pin {:#04x}: sensor {:#010x}. {}", w.nid, s.crudo, SIN_PRESENCIA),
            Some(_) if de_amd => {
                let falta = match amd::leer_eld(ctl, codec, w.nid) {
                    Ok(Some(e)) => {
                        eld = Some(e);
                        None
                    }
                    Ok(None) => Some(String::from("la gráfica no dio descriptores de audio")),
                    Err(f) => Some(format!("no se pudo leer lo que el monitor acepta: {}", f)),
                };
                if let Some(falta) = falta {
                    aviso = format!("pin {:#04x}: hay presencia pero {}; se supone el audio básico (PCM estéreo, 32, 44,1 y 48 kHz, 16 bits)", w.nid, falta);
                    eld = Some(Eld::basico());
                }
            }
            Some(s) if s.eld_valido => match hdmi::leer_eld(ctl, codec.direccion, w.nid) {
                Ok(e) => {
                    if e.is_none() {
                        aviso = format!("el sensor del pin {:#04x} dice ELD válido ({:#010x}) pero la lectura del ELD no trajo ningún dato", w.nid, s.crudo);
                    }
                    eld = e;
                }
                Err(f) => aviso = format!("no se pudo leer el ELD del pin {:#04x}: {}", w.nid, f),
            },
            Some(s) => aviso = format!("pin {:#04x}: sensor {:#010x}: hay presencia pero el ELD todavía no es válido", w.nid, s.crudo),
            None => {}
        }
    }
    Medida { conexion, sensor, eld, aviso }
}
