//! La tarjeta cuando el audio va por el DSP: el firmware SOF cargado en él, la
//! topología que dice sus tuberías y el controlador HDA, que pone el DMA.
//!
//! Los códecs cuelgan de tres sitios y cada uno tiene su intervalo de puertos:
//! HD Audio (su dirección), SoundWire (`0x100 + enlace * 16 + número`) e I²S
//! (`0x200` el códec, `0x201` el amplificador). Lo que no pasa por un códec
//! (los micrófonos digitales) son puntos de la propia tarjeta. Un códec de HD
//! Audio sin camino en la topología, o con el DSP sin arrancar, va por el DMA
//! directo, como en el controlador HDA simple.
//!
//! - **Si el firmware se cae** (o no contesta) se apaga el DSP, se carga otra
//!   vez y se rehacen los flujos, hasta tres veces.
//! - **Al dormir** se paran los flujos, se le pide al firmware que guarde su
//!   contexto y se apaga. **Al despertar** se carga de nuevo; `reprogramar`
//!   rehace los flujos y `continuar` arranca los que corrían.
//! - **En ahorro**, sin flujos en marcha, el DSP y el controlador quedan en D0i3.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write as _;

use biblioteca as nv;
use biblioteca::interfaz::Paquete;
use codec_hda::verbos::{
    GRUPO_AUDIO, INTENTOS, NODO_RAIZ, P_NODOS, P_REVISION, P_TIPO_GRUPO, P_VENDEDOR, V_LEER_SUBSISTEMA, formato_hda,
};
use codec_hda::{CodecGenerico, hardware};
use codecs_soc::Medios;
use controlador::familias::Comun;
use controlador::familias::sonido::{
    CodecSonido, Destino, Enlace, EnlaceDigital, EnlaceI2s, FRECUENCIAS, FlujoAbierto, Formato, FormatoI2s, Hijo, Modo,
    Novedad, OrdenCanales, PedidoFlujo, Posicion, Presencia, Punto, Reanudacion, Sentido, TarjetaSonido, TipoPunto,
    hijo_soundwire, soundwire,
};
use controlador::fallo::Causa;
use controlador::modulo::Diario;
use controlador::{AparatoModulo, Avisos, Fallo, Firmware, Identidad};
use nv::sinc::Mutex;
use nv::tiempo::Duracion;
use soundwire::bus::PedidoSdw;
use sof::bytes::u32_en;
use sof::firmware::{Imagen3, Imagen4, Tabla4};
use sof::motor::{Anfitrion, FormatoPcm, Motor};
use sof::tplg::{ConfigHw, Topologia};
use sof::{ipc3, ipc4};

use crate::arranque::{self, Capacidades};
use crate::controlador_hda::{AVISO_IRQ, Controlador};
use crate::dai::Enlaces;
use crate::enlace;
use crate::enlace_dma;
use crate::flujo::FlujoHw;
use crate::ipc::{Canal, Novedad as Aviso};
use crate::nhlt::Nhlt;
use crate::plataforma::{Gen, Plataforma};
use crate::puerta::{Puerta, Ventana};
use crate::registros::{CORBCTL, GCTL, INTCTL, RIRBCTL};
use crate::sdw::Sdw;
use crate::topologias::{self, Equipo};

const DIRECCIONES: u8 = 15;
const PUERTO_SDW: u32 = 0x100;
const PUERTO_I2S: u32 = 0x200;
const PUERTO_AMPLIFICADOR: u32 = 0x201;
const VENDEDOR_INTEL: u16 = 0x8086;
const REINICIOS_MAXIMOS: u32 = 3;
const PLAZO_LISTO_MS: u64 = 3000;
/// Banderas de `PM_GATE` y de `SET_D0IX`.
const PG_PERMITIR_NO: u32 = 1 << 2;
const PG_SIN_TRAZA: u32 = 1 << 4;
/// Lo que mide el mensaje `FW_READY` del IPC 3; detrás van los datos añadidos.
const LARGO_FW_LISTO: usize = 108;
const EXT_VENTANAS: u32 = 1;
const VENTANA_BAJADA: u32 = 0;
const VENTANA_SUBIDA: u32 = 1;
/// Amplificadores I²S que la topología trata como tales.
const AMPLIFICADORES: &[&str] = &[
    "MX98357A", "MX98360A", "MX98373", "MX98390", "10EC1011", "10EC1015", "RTL1015", "RTL1019", "CSC3541", "CLSA3541", "CSC355C", "CSC356C",
    "TXNW2781", "TIAS2781", "TXNW2563", "AWDZ8399",
];

/// El camino de un flujo por el DSP.
#[derive(Clone, Copy)]
struct Camino {
    /// El flujo en el motor; `None` si se perdió y no se pudo rehacer.
    motor: Option<usize>,
    pcm: usize,
    captura: bool,
    formato: FormatoPcm,
    anfitrion: Anfitrion,
    /// HD Audio: el DMA del enlace y el formato con que va.
    enlace_hda: Option<u16>,
    /// SoundWire: enlace, PDI y flujo del bus.
    sdw: Option<(u8, u8, usize)>,
    alh: Option<u32>,
}

struct Flujo {
    hw: FlujoHw,
    dsp: Option<Camino>,
    corria: bool,
}

/// Con qué se arma la tarjeta.
pub struct Piezas {
    pub ctl: Controlador,
    pub nombre: String,
    pub subsistema: (u16, u16),
    pub plat: Plataforma,
    pub ventana: Ventana,
    pub ipc: u8,
    pub firmware: Firmware,
    /// El firmware del DSP; `None` para quedarse en HD Audio simple.
    pub imagen: Option<Vec<u8>>,
    pub nhlt: Option<Vec<u8>>,
    /// Por qué se eligió una cosa o la otra.
    pub motivo: String,
}

pub struct TarjetaDsp {
    ctl: Arc<Mutex<Controlador>>,
    nombre: String,
    subsistema: (u16, u16),
    plat: Plataforma,
    caps: Capacidades,
    canal: Canal,
    ipc: u8,
    archivo: Firmware,
    /// Lo que se le entrega a la ROM; vacío si no se usa el DSP.
    cuerpo: Vec<u8>,
    tabla: Option<Tabla4>,
    motor: Option<Motor>,
    puntos: Vec<sof::motor::Punto>,
    topologia: String,
    version: String,
    nhlt: Option<Vec<u8>>,
    sdw: Option<Sdw>,
    /// Los códecs I²S por los que el servicio preguntó, y si falta mirar la
    /// topología con ellos.
    codecs: Mutex<(Vec<String>, bool)>,
    vendedores: [u16; 15],
    flujos: Vec<Flujo>,
    publicados: u16,
    vivo: bool,
    ahorro: bool,
    en_d0i3: bool,
    reinicios: u32,
    fallos: Vec<String>,
    diario: Diario,
}

fn identificar(ctl: &mut Controlador, direccion: u8) -> (u32, u32, u32) {
    let mut vendedor = 0;
    for _ in 0..INTENTOS * 2 {
        match ctl.parametro(direccion, NODO_RAIZ, P_VENDEDOR) {
            Ok(v) if v != 0 && v != 0xffff_ffff => {
                vendedor = v;
                break;
            }
            _ => nv::hilo::dormir(Duracion::desde_ms(10)),
        }
    }
    if vendedor == 0 {
        return (0, 0, 0);
    }
    let revision = ctl.parametro(direccion, NODO_RAIZ, P_REVISION).unwrap_or(0);
    let nodos = ctl.parametro(direccion, NODO_RAIZ, P_NODOS).unwrap_or(0);
    let (primero, cantidad) = (((nodos >> 16) & 0xff) as u16, (nodos & 0xff) as u16);
    let mut subsistema = 0;
    for grupo in primero..primero.saturating_add(cantidad) {
        if ctl.parametro(direccion, grupo, P_TIPO_GRUPO).is_ok_and(|t| (t & 0xff) as u8 == GRUPO_AUDIO) {
            subsistema = ctl.v12(direccion, grupo, V_LEER_SUBSISTEMA, 0).unwrap_or(0);
            break;
        }
    }
    (vendedor, revision, subsistema)
}

/// Lee del `FW_READY` dónde quedan los buzones.
fn ventanas(puerta: &mut Puerta, m: &[u8]) {
    let mut en = LARGO_FW_LISTO;
    for _ in 0..16 {
        let (largo, orden, tipo) = (u32_en(m, en) as usize, u32_en(m, en + 4), u32_en(m, en + 8));
        if orden != ipc3::GLB_FW_LISTO || largo < 12 || en + largo > m.len() {
            break;
        }
        if tipo == EXT_VENTANAS {
            for i in 0..u32_en(m, en + 12).min(8) as usize {
                let e = en + 16 + 24 * i;
                let (region, id, desde) = (u32_en(m, e + 4), u32_en(m, e + 8), u32_en(m, e + 20) as usize);
                let donde = puerta.memoria(id).saturating_add(desde);
                match region {
                    VENTANA_BAJADA => puerta.bajada = donde,
                    VENTANA_SUBIDA => puerta.subida = donde,
                    _ => {}
                }
            }
        }
        en += largo;
    }
}

fn mascara_frecuencias(alsa: u32) -> u32 {
    // Los bits de ALSA, por frecuencia.
    const ALSA: [u32; 13] = [5512, 8000, 11025, 16000, 22050, 32000, 44100, 48000, 64000, 88200, 96000, 176400, 192000];
    let mut m = 0;
    for (i, f) in ALSA.iter().enumerate() {
        if alsa & (1 << i) != 0
            && let Some(j) = FRECUENCIAS.iter().position(|x| x == f)
        {
            m |= 1 << j;
        }
    }
    if m == 0 { 1 << 6 } else { m }
}

/// Los modos que admite un PCM de la topología: 16 y 32 bits.
fn modos(p: &sof::motor::Punto) -> Vec<Modo> {
    const S16: u64 = 1 << 2;
    const S32: u64 = 1 << 10;
    let mut profundidades = 0;
    if p.formatos & S16 != 0 || p.formatos == 0 {
        profundidades |= 1 << 1;
    }
    if p.formatos & S32 != 0 {
        profundidades |= 1 << 4;
    }
    let desde = p.canales_min.clamp(1, 8);
    let hasta = p.canales_max.clamp(desde, 8);
    (desde..=hasta).map(|canales| Modo { canales, frecuencias: mascara_frecuencias(p.frecuencias), profundidades }).collect()
}

fn enlace_i2s(c: &ConfigHw, captura: bool) -> EnlaceI2s {
    let formato = match c.formato & 0xf {
        3 => FormatoI2s::JustificadoIzquierda,
        4 => FormatoI2s::DspA,
        5 => FormatoI2s::DspB,
        _ => FormatoI2s::I2s,
    };
    EnlaceI2s {
        formato,
        bits_ranura: c.bits_ranura.min(32) as u8,
        ranuras: c.ranuras.min(32) as u8,
        mascara: if captura { c.rx } else { c.tx },
        reloj_bit_hz: c.bclk_hz,
        reloj_maestro_hz: c.mclk_hz,
        codec_amo: !c.codec_consume_bclk,
    }
}

impl TarjetaDsp {
    pub fn nueva(piezas: Piezas) -> Result<TarjetaDsp, Fallo> {
        let Piezas { ctl, nombre, subsistema, plat, ventana, ipc, firmware, imagen, nhlt, motivo } = piezas;
        // Sin la capacidad de proceso no hay DSP: queda el DMA directo.
        let (caps, imagen) = match Capacidades::leer(&ctl) {
            Ok(c) => (c, imagen),
            Err(f) if imagen.is_none() => {
                nv::eprintln!("intel-dsp: {}", f);
                (Capacidades::default(), None)
            }
            Err(f) => return Err(f),
        };
        let (cuerpo, tabla, version) = match &imagen {
            None => (Vec::new(), None, String::new()),
            Some(imagen) if ipc == 3 => (Imagen3::leer(imagen)?.cuerpo.to_vec(), None, String::new()),
            Some(imagen) => {
                let cabecera = if plat.gen_ == Gen::Cavs15 { 0x284 } else { 0x2000 };
                let i = Imagen4::leer(imagen, cabecera)?;
                let (a, b, c, d) = i.version;
                (i.cuerpo.to_vec(), Some(i.tabla.clone()), format!("{} {a}.{b}.{c}.{d}", i.nombre))
            }
        };
        let diario = Diario::nuevo(&nombre);
        let mut t = TarjetaDsp {
            ctl: Arc::new(Mutex::new(ctl)),
            nombre,
            subsistema,
            plat,
            caps,
            canal: Canal::nuevo(Puerta::nueva(ventana, plat.gen_), ipc == 4),
            ipc,
            archivo: firmware,
            cuerpo,
            tabla,
            motor: None,
            puntos: Vec::new(),
            topologia: String::new(),
            version,
            nhlt,
            sdw: None,
            codecs: Mutex::new((Vec::new(), false)),
            vendedores: [0; 15],
            flujos: Vec::new(),
            publicados: 0,
            vivo: false,
            ahorro: false,
            en_d0i3: false,
            reinicios: 0,
            fallos: Vec::new(),
            diario,
        };
        t.diario.anotar(motivo);
        if !t.cuerpo.is_empty() {
            match t.arrancar_dsp() {
                Ok(()) => t.buscar_soundwire(),
                // Los códecs de HD Audio siguen andando sin el DSP.
                Err(f) => t.fallos.push(format!("el DSP no arrancó (HD Audio sigue por DMA directo): {f}")),
            }
            t.cargar_topologia();
        }
        Ok(t)
    }

    fn arrancar_dsp(&mut self) -> Result<(), Fallo> {
        self.vivo = false;
        self.en_d0i3 = false;
        self.canal.puerta = Puerta::nueva(self.canal.puerta.ventana.clone(), self.plat.gen_);
        self.canal.novedades.clear();
        self.canal.caido = false;
        {
            let mut ctl = self.ctl.tomar();
            let con_sdw = self.plat.gen_ != Gen::Atom;
            arranque::cargar(&mut ctl, &self.caps, &self.canal.puerta, &self.plat, &self.cuerpo, con_sdw)?;
        }
        self.canal.esperar_listo(PLAZO_LISTO_MS)?;
        for n in core::mem::take(&mut self.canal.novedades) {
            if let Aviso::Listo3(m) = n {
                let listo = ipc3::leer_fw_listo(&m)?;
                let (a, b, c, d) = listo.version;
                self.version = format!("{} {a}.{b}.{c}.{d}, ABI {:#010x}", listo.etiqueta, listo.abi);
                ventanas(&mut self.canal.puerta, &m);
            }
        }
        self.vivo = true;
        self.diario.anotar(format!("DSP en marcha con el firmware {}", self.version));
        Ok(())
    }

    fn buscar_soundwire(&mut self) {
        if !matches!(self.plat.gen_, Gen::Cavs | Gen::Ace1 | Gen::Ace2) {
            return;
        }
        let ctl = self.ctl.tomar();
        let ventana = self.canal.puerta.ventana.clone();
        match Sdw::nuevo(ventana, &self.plat, &ctl.aparato, self.caps.multienlace) {
            Ok(mut s) => {
                s.enumerar();
                for n in core::mem::take(&mut s.notas) {
                    self.diario.anotar(n);
                }
                if !s.enlaces.is_empty() {
                    self.sdw = Some(s);
                }
            }
            Err(f) => self.diario.anotar(format!("SoundWire: {f}")),
        }
    }

    fn equipo(&self) -> Equipo {
        let soundwire = self
            .sdw
            .iter()
            .flat_map(|s| &s.enlaces)
            .flat_map(|e| e.perifericos.iter().map(move |p| (e.numero, p.id.fabricante, p.id.pieza)))
            .collect();
        Equipo {
            soundwire,
            codecs: self.codecs.tomar().0.clone(),
            hda: self.ctl.tomar().codecs != 0,
            microfonos: self.nhlt.as_deref().map_or(0, |t| Nhlt::leer(t).microfonos()),
        }
    }

    /// Busca y lee la topología de este equipo. Con flujos abiertos no se cambia.
    fn cargar_topologia(&mut self) -> bool {
        self.codecs.tomar().1 = false;
        if !self.vivo || self.flujos.iter().any(|f| f.dsp.is_some()) {
            return false;
        }
        let equipo = self.equipo();
        let carpeta = self.plat.carpeta_topologias(self.ipc);
        let rutas: Vec<String> =
            topologias::candidatas(self.plat.nombre, &equipo).iter().map(|n| format!("{carpeta}/{n}")).collect();
        if rutas.is_empty() || rutas.iter().any(|r| *r == self.topologia) {
            return false;
        }
        let nombres: Vec<&str> = rutas.iter().map(String::as_str).collect();
        let leida = self.archivo.primero(&nombres).and_then(|(nombre, bytes)| {
            Ok((String::from(nombre), Topologia::leer(&bytes).map_err(|f| f.en(nombre))?))
        });
        match leida {
            Ok((nombre, t)) => {
                if self.nhlt.is_none() {
                    self.nhlt = t.nhlt().map(<[u8]>::to_vec);
                }
                let motor = Motor::nuevo(t, self.tabla.clone());
                self.puntos = motor.puntos();
                self.motor = Some(motor);
                self.diario.anotar(format!("topología {nombre}: {} PCM", self.puntos.len()));
                self.topologia = nombre;
                true
            }
            Err(f) => {
                self.fallos.push(format!("falta la topología del DSP ({}): {f}", rutas.join(" o ")));
                false
            }
        }
    }

    // --- Elegir el PCM ------------------------------------------------------------------------

    fn punto_para(&self, puerto: u32, captura: bool) -> Option<usize> {
        let sirve = |p: &sof::motor::Punto| {
            if p.captura != captura {
                return false;
            }
            let texto = |s: &str| p.nombre.contains(s) || p.dai_nombre.contains(s);
            match puerto {
                0..PUERTO_SDW => {
                    let digital = self.vendedores.get(puerto as usize) == Some(&VENDEDOR_INTEL);
                    p.dai == "HDA" && if digital { texto("HDMI") || texto("iDisp") } else { texto("Analog") }
                }
                PUERTO_SDW..PUERTO_I2S => {
                    p.dai == "ALH" && p.dai_nombre.contains(&format!("SDW{}-", (puerto >> 4) & 0xf))
                }
                PUERTO_I2S => p.dai == "SSP" && !texto("Speaker") && !texto("Amp"),
                _ => p.dai == "SSP" && (texto("Speaker") || texto("Amp")),
            }
        };
        let ocupado = |pcm: usize| self.flujos.iter().any(|f| f.dsp.is_some_and(|c| c.pcm == pcm && c.captura == captura));
        let mut segundo = None;
        for (i, p) in self.puntos.iter().enumerate() {
            if !sirve(p) {
                continue;
            }
            if !ocupado(p.pcm) {
                return Some(i);
            }
            segundo = segundo.or(Some(i));
        }
        // Sin uno propio, el primero de ese bus: hay topologías de un solo PCM.
        segundo.or_else(|| {
            let bus = match puerto {
                PUERTO_SDW..PUERTO_I2S => "ALH",
                PUERTO_I2S | PUERTO_AMPLIFICADOR => "SSP",
                _ => return None,
            };
            self.puntos.iter().position(|p| p.captura == captura && p.dai == bus && !ocupado(p.pcm))
        })
    }

    // --- Flujos ---------------------------------------------------------------------------------

    fn posicion_de(&self, flujo: u32) -> Option<usize> {
        self.flujos.iter().position(|f| f.hw.sd == flujo as usize)
    }

    fn sin_flujo(flujo: u32) -> Fallo {
        Fallo::nuevo(Causa::Argumento, format!("el controlador no tiene abierto el flujo {}", flujo))
    }

    fn descriptor_libre(&self, ctl: &Controlador, captura: bool) -> Result<usize, Fallo> {
        let (iss, oss, bss) = (ctl.iss, ctl.oss, ctl.bss);
        let libre = |n: &usize| !self.flujos.iter().any(|f| f.hw.sd == *n);
        let sd = if captura { (0..iss).chain(iss + oss..iss + oss + bss).find(libre) } else { (iss..iss + oss).find(libre) };
        sd.ok_or_else(|| {
            let cuales = if captura { "entrada" } else { "salida" };
            Fallo::nuevo(Causa::Sistema(nv::Error::SinRecursos), format!("{}: no quedan flujos de {cuales}", self.nombre))
        })
    }

    fn motor_abrir(&mut self, c: &Camino, etiqueta_enlace: u8) -> Result<usize, Fallo> {
        let motor = self.motor.as_mut().ok_or_else(|| Fallo::protocolo("no hay topología cargada"))?;
        let nhlt = self.nhlt.as_deref().map(Nhlt::leer);
        let mut enlaces = Enlaces { nhlt: nhlt.as_ref(), etiqueta_enlace, alh: c.alh };
        motor.abrir(&mut self.canal, &mut enlaces, c.pcm, c.captura, c.formato, c.anfitrion)
    }

    /// Un flujo por el DSP, por el PCM `i`; `puerto` es el del códec, si lo hay.
    fn abrir_dsp(&mut self, i: usize, puerto: Option<u32>, formato: Formato) -> Result<FlujoAbierto, Fallo> {
        self.despertar();
        let p = self.puntos.get(i).ok_or_else(|| Fallo::protocolo("PCM del DSP que no existe"))?;
        let (pcm, captura, dai, dai_formato, config) = (p.pcm, p.captura, p.dai.clone(), p.dai_formato.clone(), p.dai_config);
        if formato.bits != 16 && formato.bits != 32 {
            return Err(Fallo::no_soportado("por el DSP solo van muestras de 16 o 32 bits"));
        }
        let fmt = formato_hda(formato.frecuencia, formato.bits, formato.canales)
            .ok_or_else(|| Fallo::no_soportado("esa frecuencia o esos canales no tienen formato HDA"))?;
        let cuadro = formato.bytes_cuadro();
        let bps = u64::from(formato.frecuencia) * cuadro as u64;
        let (hw, sd) = {
            let mut ctl = self.ctl.tomar();
            let sd = self.descriptor_libre(&ctl, captura)?;
            self.caps.desacoplar(&ctl, sd, true);
            let hw = FlujoHw::armar(&mut ctl, sd, fmt, cuadro, bps, captura);
            if hw.is_err() {
                self.caps.desacoplar(&ctl, sd, false);
            }
            (hw?, sd)
        };
        let anfitrion = Anfitrion {
            etiqueta: u32::from(hw.etiqueta),
            tabla: 0,
            paginas: 0,
            bytes: hw.bytes_bufer as u32,
            bytes_periodo: hw.bytes_fragmento as u32,
        };
        let pcm_formato =
            FormatoPcm { frecuencia: formato.frecuencia, contenedor: formato.bits, validos: formato.bits, canales: formato.canales };
        let mut camino =
            Camino { motor: None, pcm, captura, formato: pcm_formato, anfitrion, enlace_hda: None, sdw: None, alh: None };
        let etiqueta = hw.etiqueta;
        self.flujos.push(Flujo { hw, dsp: Some(camino), corria: false });
        let digital = match self.enlazar(&mut camino, sd, etiqueta, &dai, &dai_formato, config, puerto, formato) {
            Ok(d) => d,
            Err(f) => {
                if let Some(x) = self.flujos.last_mut() {
                    x.dsp = Some(camino);
                }
                self.cerrar_flujo(sd as u32);
                return Err(f);
            }
        };
        let abierto = self.motor_abrir(&camino, etiqueta);
        camino.motor = abierto.as_ref().ok().copied();
        if let Some(x) = self.flujos.last_mut() {
            x.dsp = Some(camino);
        }
        if let Err(f) = abierto {
            self.cerrar_flujo(sd as u32);
            return Err(f.en("armar las tuberías del DSP"));
        }
        let enlace = Enlace { formato: digital.0, digital: digital.1 };
        Ok(FlujoAbierto { flujo: sd as u32, enlace, adelanto_us: 0, latencia_us: 0 })
    }

    /// Prepara el lado del enlace de un flujo del DSP. Devuelve el formato y el
    /// enlace que ve el códec.
    #[allow(clippy::too_many_arguments)]
    fn enlazar(
        &mut self,
        camino: &mut Camino,
        sd: usize,
        etiqueta: u8,
        dai: &str,
        dai_formato: &str,
        config: Option<ConfigHw>,
        puerto: Option<u32>,
        formato: Formato,
    ) -> Result<(Formato, EnlaceDigital), Fallo> {
        match dai {
            "HDA" => {
                // El enlace de HD Audio lleva 24 bits en 32 salvo que la
                // topología pida 16.
                let bits = if dai_formato.eq_ignore_ascii_case("s16le") { 16 } else { 24 };
                let fmt = formato_hda(formato.frecuencia, bits, formato.canales)
                    .ok_or_else(|| Fallo::no_soportado("el enlace HDA no admite ese formato"))?;
                let mut ctl = self.ctl.tomar();
                enlace_dma::armar(&mut ctl, &self.caps, sd, etiqueta, fmt, !camino.captura)?;
                camino.enlace_hda = Some(fmt);
                Ok((Formato { bits, ..formato }, EnlaceDigital::Hda { etiqueta }))
            }
            "ALH" => {
                let puerto = puerto.ok_or_else(|| Fallo::protocolo("un flujo SoundWire sin códec"))?;
                let numero = ((puerto >> 4) & 0xf) as u8;
                let sdw = self.sdw.as_mut().ok_or_else(|| Fallo::ausente("SoundWire"))?;
                let (pdi, alh) = sdw.tomar_pdi(numero, camino.captura, formato.canales)?;
                let pedido = PedidoSdw {
                    puerto: pdi,
                    entrada: camino.captura,
                    frecuencia: formato.frecuencia,
                    bits: formato.bits,
                    canales: formato.canales,
                };
                let abierto = sdw
                    .enlace(numero)
                    .ok_or_else(|| Fallo::ausente("el enlace SoundWire"))
                    .and_then(|e| e.bus.abrir_flujo(pedido));
                match abierto {
                    Ok((id, puerto_datos)) => {
                        camino.sdw = Some((numero, pdi, id));
                        camino.alh = Some(alh);
                        Ok((formato, EnlaceDigital::SoundWire(puerto_datos)))
                    }
                    Err(f) => {
                        sdw.soltar_pdi(numero, pdi);
                        Err(f)
                    }
                }
            }
            "SSP" => {
                let config = config.ok_or_else(|| Fallo::protocolo("la topología no dice cómo va el SSP"))?;
                Ok((formato, EnlaceDigital::I2s(enlace_i2s(&config, camino.captura))))
            }
            _ => Ok((formato, EnlaceDigital::Interno)),
        }
    }

    /// El DMA directo del controlador al códec de HD Audio, sin DSP.
    fn abrir_directo(&mut self, captura: bool, formato: Formato) -> Result<FlujoAbierto, Fallo> {
        let fmt = formato_hda(formato.frecuencia, formato.bits, formato.canales)
            .ok_or_else(|| Fallo::no_soportado("esa frecuencia, bits o canales no tienen formato HDA"))?;
        let cuadro = formato.bytes_cuadro();
        let bps = u64::from(formato.frecuencia) * cuadro as u64;
        let mut ctl = self.ctl.tomar();
        let sd = self.descriptor_libre(&ctl, captura)?;
        let hw = FlujoHw::armar(&mut ctl, sd, fmt, cuadro, bps, captura)?;
        let enlace = Enlace { formato, digital: EnlaceDigital::Hda { etiqueta: hw.etiqueta } };
        self.flujos.push(Flujo { hw, dsp: None, corria: false });
        Ok(FlujoAbierto { flujo: sd as u32, enlace, adelanto_us: 0, latencia_us: 0 })
    }

    fn arrancar_flujo(&mut self, i: usize) -> Result<(), Fallo> {
        let camino = self.flujos[i].dsp;
        if camino.is_some() {
            self.despertar();
        }
        if let Some(c) = camino
            && let Some((numero, _, id)) = c.sdw
            && let Some(e) = self.sdw.as_mut().and_then(|s| s.enlace(numero))
        {
            e.bus.iniciar_flujo(id)?;
        }
        {
            let mut ctl = self.ctl.tomar();
            if camino.is_some_and(|c| c.enlace_hda.is_some()) {
                enlace_dma::correr(&ctl, &self.caps, self.flujos[i].hw.sd, true);
            }
            self.flujos[i].hw.iniciar(&mut ctl);
        }
        if let Some(c) = camino {
            let id = c.motor.ok_or_else(|| Fallo::protocolo("el flujo del DSP se perdió al reiniciarlo"))?;
            let motor = self.motor.as_mut().ok_or_else(|| Fallo::protocolo("no hay topología cargada"))?;
            motor.iniciar(&mut self.canal, id)?;
        }
        Ok(())
    }

    fn parar_flujo(&mut self, i: usize) {
        let camino = self.flujos[i].dsp;
        if let Some(Camino { motor: Some(id), .. }) = camino
            && self.vivo
        {
            self.despertar();
            if let Some(motor) = self.motor.as_mut()
                && let Err(f) = motor.parar(&mut self.canal, id)
            {
                self.diario.avisar(format!("parar el flujo en el DSP: {f}"));
            }
        }
        {
            let mut ctl = self.ctl.tomar();
            self.flujos[i].hw.detener(&mut ctl);
            if camino.is_some_and(|c| c.enlace_hda.is_some()) {
                enlace_dma::correr(&ctl, &self.caps, self.flujos[i].hw.sd, false);
            }
        }
        if let Some(Camino { sdw: Some((numero, _, id)), .. }) = camino
            && let Some(e) = self.sdw.as_mut().and_then(|s| s.enlace(numero))
        {
            e.bus.detener_flujo(id);
        }
        self.dormitar();
    }

    /// Vuelve a hacer en el DSP recién cargado los flujos abiertos.
    fn rehacer(&mut self) -> Vec<String> {
        if let Some(m) = self.motor.as_mut() {
            m.olvidar();
        }
        let mut notas = Vec::new();
        for i in 0..self.flujos.len() {
            let Some(mut c) = self.flujos[i].dsp else { continue };
            let (sd, etiqueta) = (self.flujos[i].hw.sd, self.flujos[i].hw.etiqueta);
            {
                let mut ctl = self.ctl.tomar();
                self.caps.desacoplar(&ctl, sd, true);
                if let Some(fmt) = c.enlace_hda
                    && let Err(f) = enlace_dma::armar(&mut ctl, &self.caps, sd, etiqueta, fmt, !c.captura)
                {
                    notas.push(format!("enlace HDA del flujo {sd}: {f}"));
                }
            }
            c.motor = None;
            if self.vivo {
                match self.motor_abrir(&c, etiqueta) {
                    Ok(id) => c.motor = Some(id),
                    Err(f) => notas.push(format!("no se pudo rehacer el flujo {sd} en el DSP: {f}")),
                }
            }
            self.flujos[i].dsp = Some(c);
        }
        notas
    }

    /// El firmware se cayó: se carga otra vez.
    fn recuperar(&mut self, por: &str) {
        self.fallos.push(format!("DSP: {por}"));
        self.vivo = false;
        arranque::apagar(&self.canal.puerta, &self.plat);
        if self.reinicios >= REINICIOS_MAXIMOS {
            self.fallos.push(String::from("el DSP ya se reinició demasiadas veces: queda apagado"));
            return;
        }
        self.reinicios += 1;
        for f in &mut self.flujos {
            f.corria = f.hw.corriendo;
        }
        {
            let mut ctl = self.ctl.tomar();
            for f in self.flujos.iter_mut().filter(|f| f.dsp.is_some()) {
                f.hw.detener(&mut ctl);
                enlace_dma::correr(&ctl, &self.caps, f.hw.sd, false);
            }
        }
        if let Err(f) = self.arrancar_dsp() {
            self.fallos.push(format!("no se pudo volver a cargar el DSP: {f}"));
            return;
        }
        let notas = self.rehacer();
        self.fallos.extend(notas);
        for i in 0..self.flujos.len() {
            if self.flujos[i].dsp.is_some() && core::mem::take(&mut self.flujos[i].corria) {
                if let Err(f) = self.arrancar_flujo(i) {
                    self.fallos.push(format!("no se pudo volver a arrancar un flujo: {f}"));
                }
            }
        }
    }

    // --- Ahorro -----------------------------------------------------------------------------------

    fn despertar(&mut self) {
        if !self.en_d0i3 {
            return;
        }
        self.en_d0i3 = false;
        if let Err(f) = arranque::d0i3(&self.ctl.tomar(), self.plat.gen_.es_ace(), false) {
            self.diario.avisar(format!("salir de D0i3: {f}"));
        }
        if let Err(f) = self.puerta_de_energia(PG_PERMITIR_NO) {
            self.diario.avisar(format!("salir de D0i3 en el DSP: {f}"));
        }
    }

    fn dormitar(&mut self) {
        if !self.ahorro || self.en_d0i3 || !self.vivo || self.flujos.iter().any(|f| f.hw.corriendo) {
            return;
        }
        if let Err(f) = arranque::d0i3(&self.ctl.tomar(), self.plat.gen_.es_ace(), true) {
            self.diario.avisar(format!("entrar en D0i3: {f}"));
            return;
        }
        match self.puerta_de_energia(PG_SIN_TRAZA) {
            Ok(()) => self.en_d0i3 = true,
            Err(f) => {
                self.diario.avisar(format!("entrar en D0i3 en el DSP: {f}"));
                let _ = arranque::d0i3(&self.ctl.tomar(), self.plat.gen_.es_ace(), false);
            }
        }
    }

    fn puerta_de_energia(&mut self, banderas: u32) -> Result<(), Fallo> {
        if self.ipc == 3 {
            ipc3::pedir(&mut self.canal, &ipc3::puerta(banderas)).map(|_| ())
        } else {
            ipc4::fijar_d0ix(&mut self.canal, banderas)
        }
    }

    // --- Avisos -----------------------------------------------------------------------------------

    fn atender_todo(&mut self, confirmar: bool) -> Vec<Novedad> {
        let mut novedades = Vec::new();
        {
            let mut ctl = self.ctl.tomar();
            let a = ctl.atender();
            ctl.interrupciones += u64::from(confirmar);
            ctl.codecs |= a.codecs;
            if ctl.codecs & !self.publicados != 0 && a.codecs != 0 {
                novedades.push(Novedad::Hijos);
            }
            for e in &a.errores {
                novedades.push(Novedad::Fallo(e.clone()));
            }
            let causa = a.errores.join("; ");
            for f in &mut self.flujos {
                let bit = 1u32.checked_shl(f.hw.sd as u32).unwrap_or(0);
                if a.flujos_con_error & bit != 0 && f.hw.averia.is_none() {
                    f.hw.averia = Some(hardware(format!("el controlador marcó error en el flujo {}: {}", f.hw.sd, causa)));
                }
                if a.flujos & bit != 0 {
                    novedades.push(Novedad::Flujo(f.hw.sd as u32));
                }
            }
        }
        if self.vivo {
            self.canal.atender();
            let mut caida = None;
            for n in core::mem::take(&mut self.canal.novedades) {
                match n {
                    Aviso::Caido(t) => caida = Some(t),
                    Aviso::Xrun(c) => self.diario.anotar(format!("el DSP avisa un vacío en el componente {c}")),
                    Aviso::Recurso(a, b) => self.diario.anotar(format!("aviso de recurso del DSP {a:#010x} {b:#010x}")),
                    Aviso::Listo3(_) | Aviso::Listo4 => caida = Some(String::from("el firmware volvió a arrancar solo")),
                }
            }
            if caida.is_none() && self.canal.caido {
                caida = Some(String::from("el firmware dejó de contestar"));
            }
            if let Some(t) = caida {
                self.recuperar(&t);
            }
        }
        if let Some(s) = self.sdw.as_mut() {
            for e in &mut s.enlaces {
                let (sucesos, fallos) = e.bus.atender();
                if !sucesos.is_empty() {
                    e.perifericos = e.bus.perifericos();
                    novedades.push(Novedad::Hijos);
                }
                novedades.extend(fallos.into_iter().map(Novedad::Fallo));
            }
        }
        // El fin de una interrupción se confirma cuando ya no queda causa.
        if confirmar {
            let mut ctl = self.ctl.tomar();
            if let Some(irq) = &mut ctl.irq {
                irq.disparos += 1;
                if let Err(e) = irq.interrupcion.confirmar() {
                    novedades.push(Novedad::Fallo(format!("InterrupcionConfirmar falló: {:?} ({})", e, e.nombre())));
                }
            }
        }
        novedades
    }
}

impl Comun for TarjetaDsp {
    fn describir(&self) -> String {
        let mut t = format!(
            "Audio por el DSP ({}), IPC {}; firmware {}; {}; topología {}; {} mensajes, {} reinicios{}\n",
            self.plat.nombre,
            self.ipc,
            if self.version.is_empty() { "sin versión" } else { &self.version },
            if !self.vivo { "DSP apagado" } else if self.en_d0i3 { "DSP en D0i3" } else { "DSP en marcha" },
            if self.topologia.is_empty() { "sin cargar" } else { &self.topologia },
            self.canal.mensajes,
            self.reinicios,
            if self.nhlt.is_some() { "; con NHLT" } else { "; sin NHLT" },
        );
        for p in &self.puntos {
            let _ = writeln!(t, "PCM {} «{}» {} → {} {}", p.pcm, p.nombre, if p.captura { "captura" } else { "reproducción" }, p.dai, p.dai_indice);
        }
        if let Some(s) = &self.sdw {
            t.push_str(&s.describir());
        }
        let c = self.ctl.tomar();
        let _ = writeln!(t, "HDA {}.{}, GCAP {:#06x}, interrupción {}, códecs (STATESTS) {:#06x}", c.version.0, c.version.1, c.gcap, c.nombre_irq(), c.codecs);
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ctl.tomar().r32(GCTL) == u32::MAX
    }

    fn suspender(&mut self) -> Vec<String> {
        self.despertar();
        let mut detenidos = 0;
        for i in 0..self.flujos.len() {
            let corria = self.flujos[i].hw.corriendo;
            if corria {
                self.parar_flujo(i);
                self.flujos[i].hw.pausado = true;
                detenidos += 1;
            }
            self.flujos[i].corria = corria;
        }
        let mut notas = alloc::vec![format!("{detenidos} flujos detenidos")];
        if let Some(s) = self.sdw.as_mut() {
            notas.extend(s.suspender());
        }
        if self.vivo {
            let guardado = if self.ipc == 3 {
                ipc3::pedir(&mut self.canal, &ipc3::guardar_contexto()).map(|_| ())
            } else {
                ipc4::fijar_dx(&mut self.canal, 1, 0)
            };
            if let Err(f) = guardado {
                notas.push(format!("el DSP no guardó su contexto: {f}"));
            }
            arranque::apagar(&self.canal.puerta, &self.plat);
            self.vivo = false;
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = Vec::new();
        {
            let mut ctl = self.ctl.tomar();
            match ctl.razon_para_retomar() {
                Some(razon) => {
                    notas.push(format!("el controlador no conserva su configuración: {razon}"));
                    ctl.retomar().map_err(|f| f.en("volver a tomar el controlador"))?;
                }
                None => ctl.renovar_interrupcion(),
            }
        }
        self.reinicios = 0;
        if !self.cuerpo.is_empty() {
            match self.arrancar_dsp() {
                Ok(()) => notas.push(String::from("DSP cargado otra vez")),
                Err(f) => notas.push(format!("el DSP no volvió a arrancar: {f}")),
            }
        }
        if self.vivo
            && let Some(s) = self.sdw.as_mut()
        {
            notas.extend(s.reanudar());
        }
        // Se perdió lo que tenía el DSP: `reprogramar` lo rehace.
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl TarjetaSonido for TarjetaDsp {
    fn hijos(&mut self) -> Vec<Hijo> {
        let presentes = self.ctl.tomar().codecs;
        let mut hijos = Vec::new();
        for direccion in (0..DIRECCIONES).filter(|d| presentes & (1 << d) != 0) {
            let (identificador, revision, subsistema) = identificar(&mut self.ctl.tomar(), direccion);
            self.vendedores[usize::from(direccion)] = (identificador >> 16) as u16;
            let aparato = enlace::Enlace {
                ctl: self.ctl.clone(),
                direccion,
                identificador,
                subsistema,
                subsistema_controlador: self.subsistema,
                revision,
            };
            hijos.push(Hijo {
                puerto: u32::from(direccion),
                identidad: Identidad::hda(identificador, subsistema, (revision & 0xffff) as u16),
                aparato: AparatoModulo::Hda(Box::new(aparato)),
            });
        }
        self.publicados = presentes;
        for e in self.sdw.iter().flat_map(|s| &s.enlaces) {
            for p in &e.perifericos {
                let id = format!("{:04x}:{:04x}", p.id.fabricante, p.id.pieza);
                hijos.push(Hijo {
                    puerto: PUERTO_SDW + u32::from(e.numero) * 16 + u32::from(p.numero),
                    identidad: Identidad::otro("soundwire", &[&id]),
                    aparato: hijo_soundwire(e.bus.aparato(*p)),
                });
            }
        }
        hijos
    }

    fn codec_incluido(&mut self, hijo: Hijo, avisos: Avisos) -> Result<Box<dyn CodecSonido>, Fallo> {
        if hijo.puerto < PUERTO_SDW {
            return Ok(Box::new(CodecGenerico::nuevo(hijo.aparato.hda()?, avisos, &[])?));
        }
        let medios = Medios { avisos, firmware: self.archivo.clone(), diario: Diario::nuevo(&self.nombre) };
        codecs_soc::codec_soundwire(soundwire(hijo.aparato)?, medios)
    }

    fn unidos(&mut self) {
        self.ctl.tomar().habilitar_interrupciones();
    }

    fn puerto_para(&self, identidad: &Identidad) -> Option<u32> {
        let id = identidad.textos.iter().find(|i| {
            codecs_soc::hay_acpi(i) || AMPLIFICADORES.iter().any(|a| a.eq_ignore_ascii_case(i))
        })?;
        {
            let mut vistos = self.codecs.tomar();
            if !vistos.0.contains(id) {
                vistos.0.push(id.clone());
                vistos.1 = true;
            }
        }
        Some(if AMPLIFICADORES.iter().any(|a| a.eq_ignore_ascii_case(id)) { PUERTO_AMPLIFICADOR } else { PUERTO_I2S })
    }

    fn modos_enlace(&self, puerto: u32, sentido: Sentido) -> Vec<Modo> {
        self.punto_para(puerto, sentido == Sentido::Entrada).and_then(|i| self.puntos.get(i)).map_or(Vec::new(), modos)
    }

    fn puntos(&self) -> Vec<Punto> {
        let motor = self.motor.as_ref();
        self.puntos
            .iter()
            .enumerate()
            .filter(|(_, p)| p.captura && p.dai == "DMIC")
            .map(|(i, p)| Punto {
                id: i as u32,
                sentido: Sentido::Entrada,
                tipo: TipoPunto::Microfono,
                nombre: format!("Micrófono digital ({})", p.nombre),
                presencia: Presencia::Fijo,
                utilizable: self.vivo,
                aviso: if self.vivo { String::new() } else { String::from("el DSP no está en marcha") },
                detalle: format!("DMIC {} por el DSP", p.dai_indice),
                modos: modos(p),
                orden: OrdenCanales::Wave,
                tope_directo: 0,
                recurso: None,
                latencia_us: 0,
                volumen_inicial: None,
                decimas_db: None,
                volumen_software: !motor.is_some_and(|m| m.tiene_volumen(p.pcm, true)),
                codec: 0,
                nodo: 0,
            })
            .collect()
    }

    fn revisar(&mut self) -> Result<Vec<Novedad>, Fallo> {
        let mut novedades = Vec::new();
        if self.codecs.tomar().1 && self.cargar_topologia() {
            novedades.push(Novedad::Puntos);
        }
        if self.ctl.tomar().codecs & !self.publicados != 0 {
            novedades.push(Novedad::Hijos);
        }
        Ok(novedades)
    }

    fn tomar_fallos(&mut self) -> Vec<String> {
        core::mem::take(&mut self.fallos)
    }

    fn fijar_volumen(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let p = self.puntos.get(punto as usize).ok_or_else(|| Fallo::protocolo("punto que no existe"))?;
        let (pcm, captura) = (p.pcm, p.captura);
        if !self.vivo {
            return Ok(None);
        }
        self.despertar();
        let motor = self.motor.as_mut().ok_or_else(|| Fallo::protocolo("no hay topología cargada"))?;
        let r = motor.volumen(&mut self.canal, pcm, captura, volumen, silencio);
        self.dormitar();
        r
    }

    fn oir_energia(&mut self, oye: bool) {
        self.ctl.tomar().oye_energia = oye;
    }

    fn abrir_flujo(&mut self, pedido: &PedidoFlujo) -> Result<FlujoAbierto, Fallo> {
        let captura = pedido.sentido == Sentido::Entrada;
        if self.codecs.tomar().1 {
            self.cargar_topologia();
        }
        match pedido.destino {
            Destino::Punto(p) => {
                if !self.vivo {
                    return Err(Fallo::ausente("el DSP"));
                }
                self.abrir_dsp(p as usize, None, pedido.formato)
            }
            Destino::Codec(puerto) => match self.punto_para(puerto, captura).filter(|_| self.vivo) {
                Some(i) => self.abrir_dsp(i, Some(puerto), pedido.formato),
                None if puerto < PUERTO_SDW => self.abrir_directo(captura, pedido.formato),
                None => Err(Fallo::no_soportado(&format!(
                    "la topología «{}» no tiene un PCM para el códec del puerto {puerto:#x}",
                    self.topologia
                ))),
            },
        }
    }

    fn escribir(&mut self, flujo: u32, datos: &[u8]) -> usize {
        self.posicion_de(flujo).map_or(0, |i| self.flujos[i].hw.escribir(datos))
    }

    fn leer(&mut self, flujo: u32, destino: &mut Vec<u8>) -> u64 {
        self.posicion_de(flujo).map_or(0, |i| self.flujos[i].hw.leer_nuevo(destino))
    }

    fn iniciar(&mut self, flujo: u32) -> Result<(), Fallo> {
        let i = self.posicion_de(flujo).ok_or_else(|| Self::sin_flujo(flujo))?;
        if let Some(a) = &self.flujos[i].hw.averia {
            return Err(a.clone());
        }
        self.arrancar_flujo(i)
    }

    fn detener(&mut self, flujo: u32) {
        if let Some(i) = self.posicion_de(flujo) {
            self.parar_flujo(i);
        }
    }

    fn avanzar(&mut self, flujo: u32) -> Result<Posicion, Fallo> {
        let i = self.posicion_de(flujo).ok_or_else(|| Self::sin_flujo(flujo))?;
        let hw = &mut self.flujos[i].hw;
        hw.actualizar(&mut self.ctl.tomar());
        if let Some(a) = &hw.averia {
            return Err(a.clone());
        }
        Ok(Posicion {
            reproducidos: hw.reproducidos,
            escritos: hw.escritos(),
            libres: hw.libres(),
            corriendo: hw.corriendo,
            en_espera: hw.interrumpido || hw.pausado,
            vacios: hw.vacios,
        })
    }

    fn cerrar_flujo(&mut self, flujo: u32) {
        let Some(i) = self.posicion_de(flujo) else { return };
        self.parar_flujo(i);
        let mut f = self.flujos.remove(i);
        if let Some(c) = f.dsp {
            if let Some(id) = c.motor
                && self.vivo
            {
                self.despertar();
                if let Some(m) = self.motor.as_mut() {
                    for e in m.cerrar(&mut self.canal, id) {
                        self.diario.avisar(format!("cerrar el flujo en el DSP: {e}"));
                    }
                }
            }
            if let Some((numero, pdi, id)) = c.sdw
                && let Some(s) = self.sdw.as_mut()
            {
                if let Some(e) = s.enlace(numero) {
                    e.bus.cerrar_flujo(id);
                }
                s.soltar_pdi(numero, pdi);
            }
        }
        {
            let mut ctl = self.ctl.tomar();
            let (sd, etiqueta) = (f.hw.sd, f.hw.etiqueta);
            f.hw.soltar(&mut ctl);
            if let Some(c) = f.dsp {
                if c.enlace_hda.is_some() {
                    enlace_dma::soltar(&ctl, &self.caps, sd, etiqueta, !c.captura);
                }
                self.caps.desacoplar(&ctl, sd, false);
            }
        }
        self.dormitar();
    }

    fn describir_flujo(&self, flujo: u32) -> String {
        let Some(i) = self.posicion_de(flujo) else { return String::new() };
        let f = &self.flujos[i];
        let por = match f.dsp {
            Some(c) => format!("por el DSP (PCM {})", c.pcm),
            None => String::from("DMA directo"),
        };
        format!("{}; {por}; {} vacíos del anillo", f.hw.descripcion(), f.hw.vacios)
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        if numero != AVISO_IRQ {
            return Vec::new();
        }
        self.atender_todo(true)
    }

    fn necesita_sondeo(&self) -> bool {
        self.ctl.tomar().irq.is_none() || self.sdw.is_some() || self.codecs.tomar().1
    }

    fn sondear(&mut self) -> Vec<Novedad> {
        let mut novedades = self.atender_todo(false);
        if self.codecs.tomar().1 && self.cargar_topologia() {
            novedades.push(Novedad::Puntos);
        }
        novedades
    }

    fn reprogramar(&mut self) -> Vec<String> {
        {
            let mut ctl = self.ctl.tomar();
            ctl.habilitar_interrupciones();
        }
        let mut notas = Vec::new();
        {
            let mut ctl = self.ctl.tomar();
            for f in &mut self.flujos {
                f.hw.pausado = false;
                f.hw.interrumpido = false;
                if f.dsp.is_some() {
                    self.caps.desacoplar(&ctl, f.hw.sd, true);
                }
                if let Err(e) = f.hw.reprogramar(&mut ctl) {
                    notas.push(format!("descriptor de flujo {}: no se pudo volver a programar: {e}", f.hw.sd));
                    f.hw.corriendo = false;
                    f.hw.averia = Some(e.en("al reanudar"));
                }
            }
        }
        notas.extend(self.rehacer());
        notas
    }

    fn continuar(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        let mut arrancados = 0;
        for i in 0..self.flujos.len() {
            let estaba = core::mem::take(&mut self.flujos[i].corria);
            {
                let hw = &mut self.flujos[i].hw;
                hw.pausado = false;
                hw.interrumpido = false;
                hw.realinear();
            }
            if !estaba {
                continue;
            }
            match self.arrancar_flujo(i) {
                Ok(()) => arrancados += 1,
                Err(f) => notas.push(format!("flujo {}: no se arranca: {f}", self.flujos[i].hw.sd)),
            }
        }
        self.dormitar();
        notas.push(format!("{arrancados} flujos vueltos a arrancar"));
        notas
    }

    fn fijar_ahorro(&mut self, ahorrar: bool) -> Result<(), Fallo> {
        self.ahorro = ahorrar;
        if ahorrar {
            self.dormitar();
        } else {
            self.despertar();
        }
        Ok(())
    }
}

impl Drop for TarjetaDsp {
    /// Sin DMA, con el DSP sin energía y el bus maestro apagado antes de que se
    /// suelte la memoria.
    fn drop(&mut self) {
        if self.ctl.tomar().r32(GCTL) == u32::MAX {
            return;
        }
        while let Some(f) = self.flujos.last() {
            let sd = f.hw.sd as u32;
            self.cerrar_flujo(sd);
        }
        if self.vivo {
            self.despertar();
            arranque::apagar(&self.canal.puerta, &self.plat);
        }
        let mut ctl = self.ctl.tomar();
        ctl.w32(INTCTL, 0);
        ctl.w8(CORBCTL, 0);
        ctl.w8(RIRBCTL, 0);
        ctl.apagar_bus();
    }
}
