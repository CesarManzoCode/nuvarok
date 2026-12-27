//! El códec genérico de HD Audio: lee el grafo de widgets, arma las rutas de
//! salida y de entrada, mira qué hay conectado en cada pin, lleva sus
//! amplificadores y engancha sus conversores a los flujos del controlador,
//! también por HDMI y DisplayPort.
//!
//! Lo usa el controlador (`ctl-sonido-hda`) para los códecs sin módulo propio. El
//! módulo de un fabricante crea un `CodecGenerico` con sus `Arreglo`s, y si le
//! hace falta más, lo envuelve en su propio `CodecSonido`.

#![no_std]

extern crate alloc;

pub mod amd;
pub mod arreglos;
pub mod bus;
pub mod codec;
pub mod hdmi;
pub mod informe;
pub mod modelos;
pub mod perfil;
pub mod ruta;
pub mod verbos;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::avisos::Avisos;
use controlador::buses::hda::CodecHda;
use controlador::fallo::{Causa, Fallo};
use controlador::familias::Comun;
use controlador::familias::sonido::{
    CodecSonido, Enlace, EnlaceDigital, Formato, Modo, Novedad, OrdenCanales, Presencia, Punto, Reanudacion, Sentido,
    TipoEnlace, TipoPunto, VOLUMEN_INICIAL,
};
use nv::interfaz::Paquete;
use nv::tiempo::{Duracion, Instante};

pub use arreglos::{Arreglo, Coeficiente, Equipo, Gpio, co};
pub use modelos::{Led, Modelo, PorPines, Rasgos, m};
pub use perfil::{CodecFabricante, Perfil, PerfilEapd, SIN_RASGOS, Salidas, armar, eapd};
pub use bus::{Bus, hardware};

use crate::codec::{Codec, InfoPin, Widget};
use crate::hdmi::Eld;
use crate::ruta::{Ruta, Sensor};
use crate::verbos::*;

/// El aviso de las respuestas que el códec manda sin que se las pidan.
const AVISO_ESPONTANEA: u32 = 0;
/// Lo que el FIFO del controlador todavía tiene cuando la posición pasa.
const LATENCIA_FIFO_US: u32 = 5_000;
/// Las frecuencias que un puerto HDMI/DP da tal cual; las más altas piden
/// multiplicar N en la gráfica.
const TOPE_HDMI: u32 = 48_000;

/// Lo que se dice de un pin HDMI/DP sin presencia.
pub const SIN_PRESENCIA: &str = "Sin presencia: la gráfica no anuncia audio en este pin. El audio de HDMI/DP lo enciende el servicio de video al fijar un modo en un monitor con audio; después llega el aviso del pin o se pide REVISAR.";

struct Salida {
    id: u32,
    pin: u16,
    /// Entrada de la lista de aparatos del pin, cuando su puerto DisplayPort
    /// admite varios monitores (MST).
    aparato: Option<u8>,
    ruta: Ruta,
    tipo: TipoPunto,
    nombre: String,
    presencia: Presencia,
    sensor: Option<Sensor>,
    eld: Option<Eld>,
    volumen: u32,
    silencio: bool,
    decimas_db: Option<i32>,
    preparada: bool,
    etiqueta_aviso: Option<u8>,
    aviso: String,
    utilizable: bool,
    conectada: bool,
}

struct Entrada {
    id: u32,
    ruta: Ruta,
    tipo: TipoPunto,
    nombre: String,
    presencia: Presencia,
    sensor: Option<Sensor>,
    armada: Result<(), String>,
    etiqueta_aviso: Option<u8>,
    volumen: u32,
    decimas_db: Option<i32>,
    conectada: bool,
}

pub struct CodecGenerico {
    bus: Bus,
    codec: Codec,
    subsistema: u32,
    arreglos: &'static [Arreglo],
    salidas: Vec<Salida>,
    entradas: Vec<Entrada>,
    siguiente: u32,
    notas: Vec<String>,
    /// Lo que no salió bien y todavía no se entregó (`tomar_fallos`).
    fallos: Vec<String>,
    /// Si su grupo de audio admite ahorrar; se pregunta la primera vez.
    admite_ahorro: Option<bool>,
    /// Los conversores que se mandaron a D3.
    dormidos: Vec<u16>,
}

/// Lo que dijo un pin.
struct Medida {
    presencia: Presencia,
    sensor: Option<Sensor>,
    eld: Option<Eld>,
    aviso: String,
}

/// Pregunta al pin si hay algo conectado y, en HDMI/DP, lee su ELD.
fn medir_pin(bus: &Bus, codec: &Codec, w: &Widget) -> Medida {
    let Some(pin) = &w.pin else {
        return Medida { presencia: Presencia::NoDetectable, sensor: None, eld: None, aviso: String::new() };
    };
    let mut aviso = String::new();
    let sensor = match ruta::leer_sensor(bus, w) {
        Ok(s) => Some(s),
        Err(f) => {
            aviso = format!("no se pudo leer el sensor del pin {:#04x}: {}", w.nid, f);
            None
        }
    };
    // Los códecs de AMD no dan el ELD ni el bit que lo anuncia: sus verbos.
    let de_amd = amd::es_amd(codec);
    let presencia = ruta::presencia_de(pin, sensor.as_ref(), de_amd);
    let mut eld = None;
    if pin.es_hdmi_dp() {
        match &sensor {
            Some(s) if !s.presente => aviso = format!("pin {:#04x}: sensor {:#010x}. {}", w.nid, s.crudo, SIN_PRESENCIA),
            Some(_) if de_amd => {
                let falta = match amd::leer_eld(bus, codec, w.nid) {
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
            Some(s) if s.eld_valido => match hdmi::leer_eld(bus, w.nid) {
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
    Medida { presencia, sensor, eld, aviso }
}

/// Deja el conversor listo para el flujo `etiqueta` y comprueba que lo guardó.
/// `antes_de_releer` es lo que además pide HDMI/DP.
fn enganchar_conversor(
    bus: &Bus,
    codec: &Codec,
    conv: u16,
    formato: Formato,
    etiqueta: u8,
    antes_de_releer: impl FnOnce() -> Result<(), Fallo>,
) -> Result<(), Fallo> {
    let fmt = formato_hda(formato.frecuencia, formato.bits, formato.canales).ok_or_else(|| {
        Fallo::nuevo(Causa::NoSoportado, format!("{} Hz, {} bits, {} canales no tienen formato HDA", formato.frecuencia, formato.bits, formato.canales))
    })?;
    let digital = codec.widget(conv).is_some_and(|w| w.es_digital());
    bus.v12(conv, V_FIJAR_POTENCIA, 0)?;
    bus.v4(conv, V4_FIJAR_FORMATO, u32::from(fmt))?;
    bus.v12(conv, V_FIJAR_FLUJO_CANAL, u32::from(etiqueta) << 4)?;
    if digital {
        bus.v12(conv, V_FIJAR_DIGITAL1, 0x01)?;
    }
    antes_de_releer()?;
    let lf = bus.v12(conv, V_LEER_FLUJO_CANAL, 0)? & 0xff;
    let ff = bus.v4(conv, V4_LEER_FORMATO, 0)? & 0xffff;
    if lf != u32::from(etiqueta) << 4 || ff != u32::from(fmt) {
        return Err(hardware(format!(
            "no guardó lo escrito: flujo y canal {:#04x} (se escribió {:#04x}), formato {:#06x} (se escribió {:#06x})",
            lf,
            u32::from(etiqueta) << 4,
            ff,
            fmt
        )));
    }
    Ok(())
}

impl CodecGenerico {
    /// Recorre el códec, aplica los arreglos que le tocan, arma sus rutas y mide
    /// cada pin. Sus avisos van por `avisos`.
    pub fn nuevo(hda: Box<dyn CodecHda>, avisos: Avisos, arreglos: &'static [Arreglo]) -> Result<CodecGenerico, Fallo> {
        CodecGenerico::eligiendo(hda, avisos, |_, _| arreglos)
    }

    /// Como `nuevo`, con los arreglos elegidos a la vista de lo recorrido.
    pub fn eligiendo(
        hda: Box<dyn CodecHda>,
        avisos: Avisos,
        elegir: impl FnOnce(&dyn CodecHda, &Codec) -> &'static [Arreglo],
    ) -> Result<CodecGenerico, Fallo> {
        let bus = Bus { hda };
        let mut codec = Codec::recorrer(&bus)?;
        let arreglos = elegir(&*bus.hda, &codec);
        arreglos::aplicar_pines(arreglos, &*bus.hda, &mut codec);
        let subsistema = bus.hda.subsistema();
        let mut c = CodecGenerico {
            fallos: codec.avisos.clone(),
            bus,
            codec,
            subsistema,
            arreglos,
            salidas: Vec::new(),
            entradas: Vec::new(),
            siguiente: 0,
            notas: Vec::new(),
            admite_ahorro: None,
            dormidos: Vec::new(),
        };
        if let Err(f) = c.bus.hda.avisar_espontaneas(&avisos, AVISO_ESPONTANEA) {
            c.fallos.push(format!("no se atenderán los avisos de sus pines: {}", f));
        }
        c.fallos.extend(arreglos::aplicar_verbos(arreglos, &c.bus, &c.codec));
        c.armar_rutas();
        Ok(c)
    }

    /// Manda además los verbos, coeficientes y líneas de `base` (lo del chip,
    /// cuando los arreglos propios son los del equipo).
    pub fn aplicar_base(&mut self, base: &'static [Arreglo]) {
        self.fallos.extend(arreglos::aplicar_verbos(base, &self.bus, &self.codec));
    }

    pub fn codec(&self) -> &Codec {
        &self.codec
    }

    /// Para quien lo envuelve: los verbos que el genérico no sabe.
    pub fn bus(&self) -> &Bus {
        &self.bus
    }

    fn etiqueta_libre(&self) -> u8 {
        let usadas = self.salidas.iter().filter_map(|s| s.etiqueta_aviso).chain(self.entradas.iter().filter_map(|e| e.etiqueta_aviso));
        (usadas.max().unwrap_or(0) % 0x3f) + 1
    }

    /// Pide el aviso de presencia de un pin, si lo sabe dar.
    fn pedir_aviso(&mut self, pin: u16) -> Option<u8> {
        let etiqueta = self.etiqueta_libre();
        let w = self.codec.widget(pin)?;
        match ruta::armar_aviso(&self.bus, w, etiqueta) {
            Ok(true) => Some(etiqueta),
            Ok(false) => None,
            Err(f) => {
                self.fallos.push(format!("pin {:#04x}: no se pudo pedir aviso por respuesta no solicitada: {}", pin, f));
                None
            }
        }
    }

    /// Arma las salidas y entradas que todavía no estén.
    fn armar_rutas(&mut self) {
        let preferidos = arreglos::conversores_preferidos(self.arreglos, &*self.bus.hda);
        let rutas_salida = ruta::rutas_de_salida(&self.codec, &preferidos);
        let rutas_entrada = ruta::rutas_de_entrada(&self.codec);
        for r in rutas_salida {
            let Some(pin) = self.pin(r.pin) else { continue };
            for aparato in self.aparatos_de(r.pin) {
                if self.salidas.iter().any(|s| s.pin == r.pin && s.aparato == aparato) {
                    continue;
                }
                // El aviso es del pin: se pide una vez.
                let etiqueta_aviso = match self.salidas.iter().find(|s| s.pin == r.pin) {
                    Some(s) => s.etiqueta_aviso,
                    None => self.pedir_aviso(r.pin),
                };
                let mut nombre = ruta::nombre_pin(r.pin, &pin);
                if let Some(n) = aparato {
                    nombre.push_str(&format!(" (monitor {})", u32::from(n) + 1));
                }
                let id = self.siguiente;
                self.siguiente += 1;
                self.salidas.push(Salida {
                    id,
                    pin: r.pin,
                    aparato,
                    tipo: ruta::tipo_de_pin(&pin),
                    nombre,
                    ruta: r.clone(),
                    presencia: Presencia::Desconectado,
                    sensor: None,
                    eld: None,
                    volumen: VOLUMEN_INICIAL,
                    silencio: false,
                    decimas_db: None,
                    preparada: false,
                    etiqueta_aviso,
                    aviso: String::new(),
                    utilizable: false,
                    conectada: false,
                });
                self.medir_salida(self.salidas.len() - 1);
            }
        }
        for r in rutas_entrada {
            if self.entradas.iter().any(|e| e.ruta.pin == r.pin) {
                continue;
            }
            let Some(pin) = self.pin(r.pin) else { continue };
            let etiqueta_aviso = self.pedir_aviso(r.pin);
            let volumen = ruta::volumen_de_captura_inicial(&self.codec, &r);
            let id = self.siguiente;
            self.siguiente += 1;
            self.entradas.push(Entrada {
                id,
                tipo: ruta::tipo_de_pin(&pin),
                nombre: ruta::nombre_pin(r.pin, &pin),
                ruta: r,
                presencia: Presencia::Desconectado,
                sensor: None,
                armada: Ok(()),
                etiqueta_aviso,
                volumen,
                decimas_db: None,
                conectada: false,
            });
            self.medir_entrada(self.entradas.len() - 1);
        }
    }

    /// Los monitores que un pin puede llevar a la vez: `[None]` salvo en un
    /// puerto DisplayPort con MST de Intel o NVIDIA.
    fn aparatos_de(&mut self, pin: u16) -> Vec<Option<u8>> {
        let digital = self.codec.widget(pin).is_some_and(|w| w.es_digital() && w.pin.as_ref().is_some_and(|p| p.es_hdmi_dp()));
        let ya = self.salidas.iter().any(|s| s.pin == pin && s.aparato.is_some());
        if !digital || !self.admite_mst() {
            return vec![None];
        }
        match self.bus.parametro(pin, P_LARGO_LISTA_APARATOS) {
            // El largo cuenta desde 0.
            Ok(largo) if largo != u32::MAX && (largo & 0x3f > 0 || ya) => (0..=(largo & 0x3f) as u8).map(Some).collect(),
            Ok(_) => vec![None],
            Err(f) => {
                self.fallos.push(format!("pin {:#04x}: no se pudo preguntar cuántos monitores admite: {}", pin, f));
                vec![None]
            }
        }
    }

    fn admite_mst(&self) -> bool {
        matches!(self.codec.vendedor >> 16, 0x8086 | 0x10de)
    }

    /// Las órdenes siguientes al pin de la salida `i` son para su monitor.
    fn elegir_aparato(&self, i: usize) -> Result<(), Fallo> {
        match self.salidas.get(i).and_then(|s| s.aparato.map(|a| (s.pin, a))) {
            Some((pin, aparato)) => self.bus.v12(pin, V_FIJAR_APARATO, u32::from(aparato)).map(|_| ()),
            None => Ok(()),
        }
    }

    fn pin(&self, nid: u16) -> Option<InfoPin> {
        self.codec.widget(nid)?.pin.clone()
    }

    /// Mide la salida `i`. Devuelve si cambió algo que un cliente ve.
    fn medir_salida(&mut self, i: usize) -> bool {
        if let Err(f) = self.elegir_aparato(i) {
            self.fallos.push(format!("no se pudo elegir el monitor del pin: {}", f));
            return false;
        }
        let Some(s) = self.salidas.get_mut(i) else { return false };
        let Some(w) = self.codec.widget(s.pin) else { return false };
        let m = medir_pin(&self.bus, &self.codec, w);
        let es_hdmi = w.pin.as_ref().is_some_and(|p| p.es_hdmi_dp());
        let anterior = s.presencia;
        let antes_utilizable = s.utilizable;
        s.utilizable = !es_hdmi || (m.presencia == Presencia::Conectado && m.eld.is_some());
        s.presencia = m.presencia;
        s.sensor = m.sensor;
        s.eld = m.eld;
        s.aviso = m.aviso;
        if !s.preparada && matches!(s.presencia, Presencia::Conectado | Presencia::Fijo) {
            match ruta::preparar_salida(&self.bus, &self.codec, &s.ruta, s.volumen, s.silencio) {
                Ok(db) => {
                    s.decimas_db = db;
                    s.preparada = true;
                }
                Err(f) => {
                    self.fallos.push(format!("{}: no se pudo armar la ruta de salida: {}", s.nombre, f));
                    s.aviso = format!("{}{}no se pudo armar la ruta: {}", s.aviso, if s.aviso.is_empty() { "" } else { " · " }, f);
                }
            }
        }
        s.presencia != anterior || s.utilizable != antes_utilizable
    }

    /// Mide la entrada `i`. Devuelve si cambió su presencia.
    fn medir_entrada(&mut self, i: usize) -> bool {
        let capturando = self.entradas.iter().any(|e| e.conectada);
        let Some(e) = self.entradas.get_mut(i) else { return false };
        let Some(w) = self.codec.widget(e.ruta.pin) else { return false };
        let m = medir_pin(&self.bus, &self.codec, w);
        let cambio = e.presencia != m.presencia;
        e.presencia = m.presencia;
        e.sensor = m.sensor;
        // Armar una entrada silencia las otras de su mezclador: solo se hace
        // al conectarse, y nunca mientras otra está capturando.
        if cambio && m.presencia != Presencia::Desconectado && !capturando {
            e.armada = ruta::preparar_entrada(&self.bus, &self.codec, &e.ruta).map_err(|f| f.to_string());
            if let Err(t) = &e.armada {
                self.fallos.push(format!("{}: no se pudo armar la ruta de entrada: {}", e.nombre, t));
            }
        }
        cambio
    }

    /// Mide cada pin con aviso (o todos). Devuelve si algo cambió.
    fn medir(&mut self, solo_con_aviso: bool) -> bool {
        let mut cambio = false;
        for i in 0..self.salidas.len() {
            if !solo_con_aviso || self.salidas[i].etiqueta_aviso.is_some() {
                cambio |= self.medir_salida(i);
            }
        }
        for i in 0..self.entradas.len() {
            if !solo_con_aviso || self.entradas[i].etiqueta_aviso.is_some() {
                cambio |= self.medir_entrada(i);
            }
        }
        cambio
    }

    /// El códec da su configuración de pin una vez; la de los de HDMI/DP la
    /// pone la gráfica y puede cambiar cuando el video enciende el audio.
    fn releer_pines_digitales(&mut self) -> Result<(), Fallo> {
        for w in self.codec.widgets.iter_mut() {
            let Some(pin) = &mut w.pin else { continue };
            if pin.es_hdmi_dp() {
                pin.config = self.bus.v12(w.nid, V_LEER_CONFIG_PREDETERMINADA, 0)?;
            }
        }
        arreglos::aplicar_pines(self.arreglos, &*self.bus.hda, &mut self.codec);
        Ok(())
    }

    /// Lo que puede el conversor de una salida, ya recortado por el monitor.
    fn modos_salida(&self, s: &Salida) -> Vec<Modo> {
        let Some(w) = self.codec.widget(s.ruta.conversor) else { return Vec::new() };
        let mut canales = w.canales().min(16);
        let (mut frecuencias, mut profundidades) = w.conversor.as_ref().map_or((0, 0), |c| (c.frecuencias, c.profundidades));
        // Los conversores digitales de AMD declaran menos de lo que aceptan:
        // 8 canales, de 32 a 192 kHz y hasta 24 bits.
        if amd::es_amd(&self.codec) && w.es_digital() {
            canales = 8;
            frecuencias |= 0x7f << 4;
            profundidades |= 0x0e;
        }
        if !matches!(s.tipo, TipoPunto::Hdmi | TipoPunto::DisplayPort) {
            return vec![Modo { canales: canales.min(2), frecuencias, profundidades }];
        }
        let eld = s.eld.clone().unwrap_or_default();
        let maximo = canales.min(u32::from(eld.canales_pcm_max()));
        let frecuencias = frecuencias & eld.frecuencias(2);
        let profundidades = profundidades & eld.profundidades();
        let mut cuantos: Vec<u32> = [2, 4, 6, 8].into_iter().filter(|&c| c <= maximo).collect();
        if !cuantos.contains(&maximo) && maximo > 0 {
            cuantos.push(maximo);
        }
        cuantos
            .into_iter()
            .map(|c| Modo { canales: c, frecuencias: eld.frecuencias(c) & frecuencias, profundidades })
            .filter(|m| m.frecuencias != 0)
            .collect()
    }

    fn punto_salida(&self, s: &Salida) -> Punto {
        let digital = matches!(s.tipo, TipoPunto::Hdmi | TipoPunto::DisplayPort);
        let mut detalle = format!("ruta {}", s.ruta.nodos_texto());
        if let Some(e) = &s.eld {
            detalle.push_str(&format!("\nELD: {}", e.resumen()));
        }
        Punto {
            id: s.id,
            sentido: Sentido::Salida,
            tipo: s.tipo,
            nombre: s.nombre.clone(),
            presencia: s.presencia,
            utilizable: s.utilizable,
            aviso: s.aviso.clone(),
            detalle,
            modos: self.modos_salida(s),
            orden: if digital { OrdenCanales::Hdmi } else { OrdenCanales::Wave },
            tope_directo: if digital { TOPE_HDMI } else { 0 },
            recurso: Some(u32::from(s.ruta.conversor)),
            latencia_us: LATENCIA_FIFO_US,
            volumen_inicial: None,
            decimas_db: s.decimas_db,
            volumen_software: false,
            codec: self.codec.direccion,
            nodo: s.pin,
        }
    }

    fn punto_entrada(&self, e: &Entrada) -> Punto {
        let conversor = self.codec.widget(e.ruta.conversor);
        let modos = conversor
            .and_then(|w| w.conversor.as_ref().map(|c| Modo { canales: w.canales().min(2), frecuencias: c.frecuencias, profundidades: c.profundidades }))
            .into_iter()
            .collect::<Vec<_>>();
        Punto {
            id: e.id,
            sentido: Sentido::Entrada,
            tipo: e.tipo,
            nombre: e.nombre.clone(),
            presencia: e.presencia,
            utilizable: e.armada.is_ok() && !modos.is_empty(),
            aviso: match &e.armada {
                Ok(()) => String::new(),
                Err(m) => format!("sin armar: {}", m),
            },
            detalle: format!("ruta {}", e.ruta.nodos_texto()),
            modos,
            orden: OrdenCanales::Wave,
            tope_directo: 0,
            recurso: Some(u32::from(e.ruta.conversor)),
            latencia_us: LATENCIA_FIFO_US,
            volumen_inicial: Some(e.volumen),
            decimas_db: e.decimas_db,
            volumen_software: false,
            codec: self.codec.direccion,
            nodo: e.ruta.pin,
        }
    }

    /// Solo si el grupo de audio declara estados extendidos y D3: sin eso,
    /// apagar algo podría costar estado o detección, y no se toca nada.
    fn puede_ahorrar(&mut self) -> Result<bool, Fallo> {
        if let Some(admite) = self.admite_ahorro {
            return Ok(admite);
        }
        let admite = match self.codec.grupo_audio {
            Some(grupo) => {
                let estados = self.bus.parametro(grupo, P_POTENCIA).map_err(|f| f.en("preguntar los estados de potencia"))?;
                estados & POTENCIA_EPSS != 0 && estados & POTENCIA_D3 != 0
            }
            None => false,
        };
        self.admite_ahorro = Some(admite);
        self.notas.push(String::from(if admite {
            "ahorro de energía: el grupo de audio declara EPSS y D3; los conversores analógicos sin flujo van a D3"
        } else {
            "ahorro de energía: el grupo de audio no declara EPSS y D3; no se toca"
        }));
        Ok(admite)
    }

    /// Manda a D3 los conversores analógicos que no están en ningún flujo. Los
    /// pines, sus amplificadores y el grupo siguen en D0, así que la detección
    /// no cambia; los digitales (HDMI, S/PDIF) no se tocan.
    fn dormir_conversores(&mut self) -> Result<(), Fallo> {
        let en_uso: Vec<u16> = self
            .salidas
            .iter()
            .filter(|s| s.conectada)
            .map(|s| s.ruta.conversor)
            .chain(self.entradas.iter().filter(|e| e.conectada).map(|e| e.ruta.conversor))
            .collect();
        let ociosos: Vec<u16> = self
            .codec
            .widgets
            .iter()
            .filter(|w| w.conversor.is_some() && !w.es_digital() && w.caps & caps_widget::POTENCIA != 0)
            .map(|w| w.nid)
            .filter(|nid| !en_uso.contains(nid) && !self.dormidos.contains(nid))
            .collect();
        for nid in ociosos {
            if self.bus.parametro(nid, P_POTENCIA)? & POTENCIA_D3 == 0 {
                continue;
            }
            // Antes de mandarlo: si la orden falla no se sabe cómo quedó.
            self.dormidos.push(nid);
            self.bus.v12(nid, V_FIJAR_POTENCIA, D3)?;
        }
        Ok(())
    }

    /// Devuelve a D0 lo que se durmió y espera a que llegue.
    fn despertar_conversores(&mut self) -> Result<(), Fallo> {
        let dormidos = core::mem::take(&mut self.dormidos);
        for &nid in &dormidos {
            self.bus.v12(nid, V_FIJAR_POTENCIA, D0)?;
        }
        let fin = Instante::ahora().mas(Duracion::desde_ms(100));
        for &nid in &dormidos {
            // El estado real está en los bits 7:4.
            while (self.bus.v12(nid, V_LEER_POTENCIA, 0)? >> 4) & 0xf != D0 {
                if fin.vencido() {
                    return Err(hardware(format!("el conversor {:#04x} no volvió a D0 en 100 ms", nid)));
                }
                nv::hilo::dormir(Duracion::desde_ms(2));
            }
        }
        Ok(())
    }

    fn salida(&self, punto: u32) -> Option<usize> {
        self.salidas.iter().position(|s| s.id == punto)
    }

    fn entrada(&self, punto: u32) -> Option<usize> {
        self.entradas.iter().position(|e| e.id == punto)
    }

    fn sin_punto(punto: u32) -> Fallo {
        Fallo::nuevo(Causa::Argumento, format!("el códec no tiene el punto {}", punto))
    }
}

impl Comun for CodecGenerico {
    fn describir(&self) -> String {
        informe::describir(&self.codec, self.subsistema, |nid| {
            let salida = self.salidas.iter().find(|s| s.pin == nid).map(|s| (s.presencia, s.sensor.map(|z| z.crudo)));
            self.entradas.iter().find(|e| e.ruta.pin == nid).map(|e| (e.presencia, e.sensor.map(|z| z.crudo))).or(salida)
        })
    }

    fn diario(&self) -> Vec<String> {
        self.notas.clone()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// El códec perdió su estado: vuelve a D0, comprueba que es el mismo, repite
    /// los avisos de sus pines, las rutas preparadas y los arreglos, y vuelve a
    /// medir.
    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = self.codec.reponer(&self.bus)?;
        // `reponer` deja en D0 todo lo que tiene control de potencia.
        self.dormidos.clear();
        for i in 0..self.salidas.len() {
            if let Err(f) = self.elegir_aparato(i) {
                notas.push(format!("no se pudo elegir el monitor del pin al reanudar: {}", f));
            }
            let s = &mut self.salidas[i];
            if let (Some(et), Some(w)) = (s.etiqueta_aviso, self.codec.widget(s.pin))
                && let Err(f) = ruta::armar_aviso(&self.bus, w, et)
            {
                notas.push(format!("{}: no se pudo volver a pedir el aviso de presencia: {}", s.nombre, f));
            }
            if s.preparada {
                match ruta::preparar_salida(&self.bus, &self.codec, &s.ruta, s.volumen, s.silencio) {
                    Ok(db) => s.decimas_db = db,
                    Err(f) => {
                        notas.push(format!("{}: no se pudo volver a armar la ruta de salida: {}", s.nombre, f));
                        s.aviso = format!("{}{}al reanudar: {}", s.aviso, if s.aviso.is_empty() { "" } else { " · " }, f);
                    }
                }
            }
        }
        for e in self.entradas.iter_mut() {
            if let (Some(et), Some(w)) = (e.etiqueta_aviso, self.codec.widget(e.ruta.pin))
                && let Err(f) = ruta::armar_aviso(&self.bus, w, et)
            {
                notas.push(format!("{}: no se pudo volver a pedir el aviso de presencia: {}", e.nombre, f));
            }
            // Las que están capturando las arma el servicio al reabrir su flujo.
            if e.armada.is_ok()
                && e.presencia != Presencia::Desconectado
                && !e.conectada
                && let Err(f) = ruta::preparar_entrada(&self.bus, &self.codec, &e.ruta)
            {
                notas.push(format!("{}: no se pudo volver a armar la ruta de entrada: {}", e.nombre, f));
                e.armada = Err(f.to_string());
            }
        }
        notas.extend(arreglos::aplicar_verbos(self.arreglos, &self.bus, &self.codec));
        self.medir(true);
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl CodecSonido for CodecGenerico {
    fn enlace(&self) -> TipoEnlace {
        TipoEnlace::Hda
    }

    fn fijar_ahorro(&mut self, activo: bool) -> Result<(), Fallo> {
        if !activo {
            return self.despertar_conversores();
        }
        if !self.puede_ahorrar()? {
            return Err(Fallo::no_soportado("el códec no declara un bajo consumo seguro"));
        }
        self.dormir_conversores()
    }

    fn puntos(&self) -> Vec<Punto> {
        let salidas = self.salidas.iter().map(|s| self.punto_salida(s));
        salidas.chain(self.entradas.iter().map(|e| self.punto_entrada(e))).collect()
    }

    fn revisar(&mut self) -> Result<Vec<Novedad>, Fallo> {
        self.releer_pines_digitales().map_err(|f| f.en("releer la configuración de los pines HDMI/DP"))?;
        self.armar_rutas();
        self.medir(false);
        Ok(vec![Novedad::Puntos])
    }

    fn tomar_fallos(&mut self) -> Vec<String> {
        core::mem::take(&mut self.fallos)
    }

    fn preparar(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        if let Some(i) = self.salida(punto) {
            self.elegir_aparato(i)?;
            let s = &mut self.salidas[i];
            s.volumen = volumen;
            s.silencio = silencio;
            let db = ruta::preparar_salida(&self.bus, &self.codec, &s.ruta, volumen, silencio).map_err(|f| f.en("armar la ruta de salida"))?;
            s.decimas_db = db;
            s.preparada = true;
            return Ok(db);
        }
        let i = self.entrada(punto).ok_or_else(|| Self::sin_punto(punto))?;
        let e = &mut self.entradas[i];
        e.volumen = volumen;
        ruta::preparar_entrada(&self.bus, &self.codec, &e.ruta).map_err(|f| f.en("armar la ruta de entrada"))?;
        let db = ruta::aplicar_volumen_captura(&self.bus, &self.codec, &e.ruta, volumen).map_err(|f| f.en("fijar el volumen de captura"))?;
        e.decimas_db = db;
        e.armada = Ok(());
        Ok(db)
    }

    fn conectar(&mut self, punto: u32, enlace: &Enlace) -> Result<(), Fallo> {
        let EnlaceDigital::Hda { etiqueta } = enlace.digital else {
            return Err(Fallo::nuevo(Causa::Argumento, "un códec de HD Audio se conecta a un flujo de HD Audio"));
        };
        let formato = enlace.formato;
        if let Some(i) = self.salida(punto) {
            self.elegir_aparato(i)?;
            let s = &self.salidas[i];
            let (bus, codec, pin, conv) = (&self.bus, &self.codec, s.pin, s.ruta.conversor);
            let digital = matches!(s.tipo, TipoPunto::Hdmi | TipoPunto::DisplayPort);
            let dp = s.eld.as_ref().is_some_and(|e| e.conexion == 1) || s.tipo == TipoPunto::DisplayPort;
            enganchar_conversor(bus, codec, conv, formato, etiqueta, || {
                if !digital {
                    return Ok(());
                }
                let ca = hdmi::asignacion(formato.canales).ok_or_else(|| {
                    Fallo::nuevo(Causa::NoSoportado, format!("HDMI/DP: {} canales no tienen asignación de canales", formato.canales))
                })?;
                if amd::es_amd(codec) {
                    amd::configurar_audio(bus, codec, pin, conv, formato.canales, ca).map_err(|f| f.en("audio HDMI/DP de AMD"))
                } else {
                    let trama = match dp {
                        false => hdmi::Trama::Hdmi,
                        true if codec.vendedor >> 16 == 0x10de => hdmi::Trama::NvidiaDisplayPort,
                        true => hdmi::Trama::DisplayPort,
                    };
                    hdmi::configurar_audio(bus, pin, conv, formato.canales, trama).map_err(|f| f.en("audio HDMI/DP"))
                }
            })
            .map_err(|f| f.en(&format!("configurar el conversor {:#04x} del códec {}", conv, codec.direccion)))?;
            self.salidas[i].conectada = true;
            return Ok(());
        }
        let i = self.entrada(punto).ok_or_else(|| Self::sin_punto(punto))?;
        let conv = self.entradas[i].ruta.conversor;
        enganchar_conversor(&self.bus, &self.codec, conv, formato, etiqueta, || Ok(()))
            .map_err(|f| f.en(&format!("configurar el conversor de entrada {:#04x} del códec {}", conv, self.codec.direccion)))?;
        self.entradas[i].conectada = true;
        Ok(())
    }

    fn desconectar(&mut self, punto: u32) -> Result<(), Fallo> {
        if let Some(i) = self.salida(punto) {
            let elegido = self.elegir_aparato(i);
            let s = &mut self.salidas[i];
            s.conectada = false;
            let mut errores = Vec::new();
            if let Err(e) = elegido {
                errores.push(e.texto);
            }
            if let Err(e) = self.bus.v12(s.ruta.conversor, V_FIJAR_FLUJO_CANAL, 0) {
                errores.push(e.texto);
            }
            if matches!(s.tipo, TipoPunto::Hdmi | TipoPunto::DisplayPort)
                && !amd::es_amd(&self.codec)
                && let Err(e) = hdmi::apagar_audio(&self.bus, s.pin)
            {
                errores.push(e.texto);
            }
            return if errores.is_empty() { Ok(()) } else { Err(hardware(errores.join("; "))) };
        }
        let i = self.entrada(punto).ok_or_else(|| Self::sin_punto(punto))?;
        let e = &mut self.entradas[i];
        e.conectada = false;
        self.bus.v12(e.ruta.conversor, V_FIJAR_FLUJO_CANAL, 0).map(|_| ())
    }

    fn fijar_volumen(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        if let Some(i) = self.salida(punto) {
            let s = &mut self.salidas[i];
            s.volumen = volumen;
            s.silencio = silencio;
            if s.preparada {
                s.decimas_db = ruta::aplicar_volumen(&self.bus, &self.codec, &s.ruta, volumen, silencio)?;
            }
            return Ok(s.decimas_db);
        }
        let i = self.entrada(punto).ok_or_else(|| Self::sin_punto(punto))?;
        let e = &mut self.entradas[i];
        e.volumen = volumen;
        e.decimas_db = ruta::aplicar_volumen_captura(&self.bus, &self.codec, &e.ruta, volumen)?;
        Ok(e.decimas_db)
    }

    fn explicar_averia(&mut self, punto: u32, averia: Fallo) -> Fallo {
        let Some(i) = self.salida(punto) else { return averia };
        let s = &self.salidas[i];
        let digital = matches!(s.tipo, TipoPunto::Hdmi | TipoPunto::DisplayPort);
        let mut texto = averia.texto;
        if let Some(z) = &s.sensor {
            texto.push_str(&format!(" (sensor del pin {:#010x})", z.crudo));
        }
        let presente = s.sensor.as_ref().is_some_and(|z| z.presente);
        let conv = s.ruta.conversor;
        let leido = |r: Result<u32, Fallo>| r.map(|v| format!("{:#x}", v)).unwrap_or_else(|f| format!("sin respuesta ({})", f.texto));
        let lf = leido(self.bus.v12(conv, V_LEER_FLUJO_CANAL, 0));
        let ff = leido(self.bus.v4(conv, V4_LEER_FORMATO, 0));
        texto.push_str(&format!(". Conversor {:#04x}: flujo y canal {}, formato {}", conv, lf, ff));
        if digital {
            texto.push_str(". El reloj de muestras de un puerto HDMI/DP lo da el bloque de audio de la gráfica y lo programa el servicio de video con el módulo de esa gráfica");
            if !presente {
                texto.push_str(". ");
                texto.push_str(SIN_PRESENCIA);
                return Fallo::nuevo(Causa::NoSoportado, texto);
            }
        }
        Fallo::nuevo(averia.causa, texto)
    }

    /// Cualquier respuesta espontánea vuelve a medir sus pines con aviso.
    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        if numero != AVISO_ESPONTANEA {
            return Vec::new();
        }
        // Un concentrador MST puede traer monitores que antes no estaban.
        let antes = self.salidas.len();
        if self.admite_mst() {
            self.armar_rutas();
        }
        if !self.medir(true) && antes == self.salidas.len() {
            return Vec::new();
        }
        vec![Novedad::Puntos]
    }
}
