//! IPC 3 de SOF: cada mensaje empieza con su largo y su orden.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::fallo::Causa;
use controlador::{Con, Fallo};

use crate::bytes::{Escritor, u32_en};
use crate::buzon::Buzon;
use crate::tplg::ConfigHw;

const GLB_RESPUESTA: u32 = 0x1 << 28;
const GLB_TPLG: u32 = 0x3 << 28;
const GLB_PM: u32 = 0x4 << 28;
const GLB_COMP: u32 = 0x5 << 28;
const GLB_FLUJO: u32 = 0x6 << 28;
pub const GLB_FW_LISTO: u32 = 0x7 << 28;
const GLB_DAI: u32 = 0x8 << 28;
const GLB_TRAZA: u32 = 0x9 << 28;

const fn orden(x: u32) -> u32 {
    x << 16
}

const TPLG_COMP_NUEVO: u32 = GLB_TPLG | orden(0x001);
const TPLG_COMP_LIBRE: u32 = GLB_TPLG | orden(0x002);
const TPLG_COMP_CONECTAR: u32 = GLB_TPLG | orden(0x003);
const TPLG_TUBERIA_NUEVA: u32 = GLB_TPLG | orden(0x010);
const TPLG_TUBERIA_LIBRE: u32 = GLB_TPLG | orden(0x011);
const TPLG_TUBERIA_COMPLETA: u32 = GLB_TPLG | orden(0x013);
const TPLG_BUFER_NUEVO: u32 = GLB_TPLG | orden(0x020);
const TPLG_BUFER_LIBRE: u32 = GLB_TPLG | orden(0x021);
const PM_GUARDAR: u32 = GLB_PM | orden(0x001);
const PM_NUCLEOS: u32 = GLB_PM | orden(0x007);
const PM_PUERTA: u32 = GLB_PM | orden(0x008);
const COMP_FIJAR_VALOR: u32 = GLB_COMP | orden(0x001);
const DAI_CONFIGURAR: u32 = GLB_DAI | orden(0x001);
const FLUJO_PARAMETROS: u32 = GLB_FLUJO | orden(0x001);
const FLUJO_LIBERAR: u32 = GLB_FLUJO | orden(0x003);
const FLUJO_ARRANCAR: u32 = GLB_FLUJO | orden(0x004);
const FLUJO_PARAR: u32 = GLB_FLUJO | orden(0x005);
const FLUJO_PAUSAR: u32 = GLB_FLUJO | orden(0x006);
const FLUJO_SOLTAR: u32 = GLB_FLUJO | orden(0x007);
const FLUJO_POSICION: u32 = GLB_FLUJO | orden(0x00a);
const FLUJO_XRUN: u32 = GLB_FLUJO | orden(0x009);

/// Clases de componente del firmware.
pub mod comp {
    pub const ANFITRION: u32 = 1;
    pub const DAI: u32 = 2;
    pub const VOLUMEN: u32 = 5;
    pub const MEZCLADOR: u32 = 6;
    pub const MUX: u32 = 7;
    pub const SRC: u32 = 8;
    pub const BUFER: u32 = 12;
    pub const EQ_IIR: u32 = 13;
    pub const EQ_FIR: u32 = 14;
    pub const DEMUX: u32 = 18;
    pub const ASRC: u32 = 19;
    pub const DCBLOCK: u32 = 20;
}

/// Volumen 0 dB en el componente de volumen (16 bits de fracción).
pub const VOLUMEN_0DB: u32 = 1 << 16;

/// El largo de la unión de parámetros de `DAI_CONFIG` (la mayor, la de DMIC).
const LARGO_PARAMETROS_DAI: usize = 164;

/// Arma un mensaje: largo, orden y cuerpo.
pub fn mensaje(cmd: u32, cuerpo: &[u8]) -> Vec<u8> {
    Escritor::nuevo().u32(8 + cuerpo.len() as u32).u32(cmd).bytes(cuerpo).fin()
}

/// Manda y comprueba el error de la respuesta.
pub fn pedir(b: &mut dyn Buzon, msg: &[u8]) -> Result<Vec<u8>, Fallo> {
    let cmd = u32_en(msg, 4);
    let r = b.pedir3(msg)?;
    if r.len() < 12 {
        return Err(Fallo::protocolo(format!("respuesta de {} bytes a {}", r.len(), nombre(cmd))));
    }
    let error = u32_en(&r, 8) as i32;
    if error != 0 {
        return Err(Fallo::nuevo(Causa::Rechazado, format!("el DSP rechazó {} con el error {}", nombre(cmd), error)));
    }
    Ok(r)
}

pub fn nombre(cmd: u32) -> String {
    let s = match cmd & 0xffff_0000 {
        TPLG_COMP_NUEVO => "COMP_NEW",
        TPLG_COMP_LIBRE => "COMP_FREE",
        TPLG_COMP_CONECTAR => "COMP_CONNECT",
        TPLG_TUBERIA_NUEVA => "PIPE_NEW",
        TPLG_TUBERIA_LIBRE => "PIPE_FREE",
        TPLG_TUBERIA_COMPLETA => "PIPE_COMPLETE",
        TPLG_BUFER_NUEVO => "BUFFER_NEW",
        TPLG_BUFER_LIBRE => "BUFFER_FREE",
        PM_GUARDAR => "CTX_SAVE",
        PM_NUCLEOS => "CORE_ENABLE",
        PM_PUERTA => "PM_GATE",
        COMP_FIJAR_VALOR => "SET_VALUE",
        DAI_CONFIGURAR => "DAI_CONFIG",
        FLUJO_PARAMETROS => "PCM_PARAMS",
        FLUJO_LIBERAR => "PCM_FREE",
        FLUJO_ARRANCAR => "TRIG_START",
        FLUJO_PARAR => "TRIG_STOP",
        _ => "",
    };
    if s.is_empty() { format!("la orden {:#010x}", cmd) } else { String::from(s) }
}

// --- Componentes ---------------------------------------------------------------------------------

/// Los datos comunes de un componente nuevo.
#[derive(Clone, Copy)]
pub struct Comp<'a> {
    pub id: u32,
    pub tuberia: u32,
    pub nucleo: u32,
    pub uuid: Option<&'a [u8; 16]>,
}

/// La configuración común: periodos y formato de las muestras.
#[derive(Clone, Copy)]
pub struct ConfigComp {
    pub periodos_destino: u32,
    pub periodos_origen: u32,
    /// 0 S16, 1 S24 en 4, 2 S32, 3 coma flotante.
    pub formato: u32,
}

/// `COMP_NEW`: cabecera del componente y lo propio de su clase (`resto`).
pub fn comp_nuevo(c: Comp<'_>, clase: u32, config: Option<ConfigComp>, resto: &[u8]) -> Vec<u8> {
    let uuid = c.uuid.filter(|u| u.iter().any(|&x| x != 0));
    let mut e = Escritor::nuevo()
        .u32(c.id)
        .u32(clase)
        .u32(c.tuberia)
        .u32(c.nucleo)
        .u32(if uuid.is_some() { 16 } else { 0 });
    if let Some(k) = config {
        e = e.u32(36).u32(0).u32(k.periodos_destino).u32(k.periodos_origen).u32(0).u32(k.formato).u32(0).ceros(8);
    }
    e = e.bytes(resto);
    if let Some(u) = uuid {
        e = e.bytes(u);
    }
    mensaje(TPLG_COMP_NUEVO, &e.fin())
}

/// `BUFFER_NEW`.
pub fn bufer_nuevo(c: Comp<'_>, largo: u32, capacidades: u32) -> Vec<u8> {
    let e = Escritor::nuevo()
        .u32(c.id)
        .u32(comp::BUFER)
        .u32(c.tuberia)
        .u32(c.nucleo)
        .u32(0)
        .u32(largo)
        .u32(capacidades)
        .ceros(8);
    mensaje(TPLG_BUFER_NUEVO, &e.fin())
}

/// Lo del planificador de una tubería.
#[derive(Clone, Copy, Default)]
pub struct Tuberia {
    pub comp_id: u32,
    pub tuberia: u32,
    pub planificado: u32,
    pub nucleo: u32,
    pub periodo_us: u32,
    pub prioridad: u32,
    pub mips: u32,
    pub cuadros: u32,
    pub dominio: u32,
}

pub fn tuberia_nueva(t: &Tuberia) -> Vec<u8> {
    let e = Escritor::nuevo()
        .u32(t.comp_id)
        .u32(t.tuberia)
        .u32(t.planificado)
        .u32(t.nucleo)
        .u32(t.periodo_us)
        .u32(t.prioridad)
        .u32(t.mips)
        .u32(t.cuadros)
        .u32(0)
        .u32(t.dominio);
    mensaje(TPLG_TUBERIA_NUEVA, &e.fin())
}

pub fn tuberia_completa(comp_id: u32) -> Vec<u8> {
    mensaje(TPLG_TUBERIA_COMPLETA, &comp_id.to_le_bytes())
}

pub fn conectar(origen: u32, destino: u32) -> Vec<u8> {
    mensaje(TPLG_COMP_CONECTAR, &Escritor::nuevo().u32(origen).u32(destino).fin())
}

pub fn comp_libre(id: u32) -> Vec<u8> {
    mensaje(TPLG_COMP_LIBRE, &id.to_le_bytes())
}

pub fn bufer_libre(id: u32) -> Vec<u8> {
    mensaje(TPLG_BUFER_LIBRE, &id.to_le_bytes())
}

pub fn tuberia_libre(id: u32) -> Vec<u8> {
    mensaje(TPLG_TUBERIA_LIBRE, &id.to_le_bytes())
}

// --- DAI, flujos y control -------------------------------------------------------------------------

/// `DAI_CONFIG`. `parametros` es la estructura del tipo de DAI, que arma la
/// plataforma; `banderas`: 1 al configurar, 2 al liberar.
pub fn dai_config(tipo: u32, indice: u32, formato: u16, banderas: u8, parametros: &[u8]) -> Vec<u8> {
    let mut p = Vec::from(parametros);
    p.resize(LARGO_PARAMETROS_DAI.max(p.len()), 0);
    let e = Escritor::nuevo().u32(tipo).u32(indice).u16(formato).u8(0).u8(banderas).ceros(32).bytes(&p);
    mensaje(DAI_CONFIGURAR, &e.fin())
}

/// El campo `format` de `DAI_CONFIG` para un enlace serie, como lo dice su
/// configuración: protocolo, inversión de relojes y quién los pone.
pub fn formato_dai(c: &ConfigHw) -> u16 {
    // Quién provee BCLK y FSYNC, visto desde el códec.
    let relojes: u32 = match (c.codec_consume_bclk, c.codec_consume_fsync) {
        (false, false) => 0,
        (true, false) => 2,
        (false, true) => 3,
        (true, true) => 4,
    };
    let inversion: u32 = match (c.bclk_invertido, c.fsync_invertido) {
        (false, false) => 0,
        (false, true) => 2,
        (true, false) => 3,
        (true, true) => 4,
    };
    ((c.formato & 0xf) | (inversion << 8) | (relojes << 12)) as u16
}

/// Los parámetros de un flujo del anfitrión.
#[derive(Clone, Copy, Default)]
pub struct Parametros {
    pub comp_id: u32,
    /// La tabla de páginas del búfer (dirección física) y su tamaño.
    pub tabla: u32,
    pub paginas: u32,
    pub bytes: u32,
    pub captura: bool,
    pub formato: u32,
    pub frecuencia: u32,
    pub etiqueta: u16,
    pub canales: u16,
    pub bytes_validos: u16,
    pub bytes_muestra: u16,
    pub bytes_periodo: u32,
    /// Si el DSP no debe escribir la posición en el buzón.
    pub sin_posicion: bool,
    /// Que la escriba cada periodo, sin que se le pida.
    pub posicion_continua: bool,
}

/// `PCM_PARAMS`; la respuesta dice dónde escribe el DSP la posición.
pub fn pcm_parametros(b: &mut dyn Buzon, p: &Parametros) -> Result<u32, Fallo> {
    let mut e = Escritor::nuevo()
        .u32(p.comp_id)
        .u32(0)
        .ceros(8)
        // sof_ipc_stream_params
        .u32(84)
        // sof_ipc_host_buffer
        .u32(28)
        .u32(p.tabla)
        .u32(p.paginas)
        .u32(p.bytes)
        .ceros(12)
        .u32(u32::from(p.captura))
        .u32(p.formato)
        .u32(0)
        .u32(p.frecuencia)
        .u16(p.etiqueta)
        .u16(p.canales)
        .u16(p.bytes_validos)
        .u16(p.bytes_muestra)
        .u32(p.bytes_periodo)
        .u16(u16::from(p.sin_posicion))
        .u8(u8::from(p.posicion_continua))
        .u8(0)
        .u16(0)
        .ceros(2);
    // El mapa de canales, en el orden de ALSA: FL, FR, FC, LFE, RL, RR.
    const MAPA: [u16; 8] = [3, 4, 7, 8, 5, 6, 9, 10];
    for (i, c) in MAPA.iter().enumerate() {
        let v = if i < usize::from(p.canales) { if p.canales == 1 { 2 } else { *c } } else { 0 };
        e = e.u16(v);
    }
    let r = pedir(b, &mensaje(FLUJO_PARAMETROS, &e.fin())).con("parámetros del PCM")?;
    Ok(u32_en(&r, 16))
}

/// Qué hacer con un flujo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Disparo {
    Arrancar,
    Parar,
    Pausar,
    Soltar,
    Liberar,
}

pub fn disparar(comp_id: u32, d: Disparo) -> Vec<u8> {
    let cmd = match d {
        Disparo::Arrancar => FLUJO_ARRANCAR,
        Disparo::Parar => FLUJO_PARAR,
        Disparo::Pausar => FLUJO_PAUSAR,
        Disparo::Soltar => FLUJO_SOLTAR,
        Disparo::Liberar => FLUJO_LIBERAR,
    };
    mensaje(cmd, &comp_id.to_le_bytes())
}

/// Fija la ganancia lineal de cada canal de un componente de volumen.
pub fn fijar_volumen(comp_id: u32, valores: &[u32]) -> Vec<u8> {
    let mut e = Escritor::nuevo()
        // `error` de la estructura de respuesta que encabeza `sof_ipc_ctrl_data`.
        .u32(0)
        .u32(comp_id)
        // VALUE_CHAN_SET y orden de volumen.
        .u32(1)
        .u32(0)
        .u32(0)
        // Búfer de datos grandes, sin usar.
        .u32(28)
        .ceros(24)
        .u32(valores.len() as u32)
        .u32(0)
        .u32(0)
        .ceros(24);
    for (i, &v) in valores.iter().enumerate() {
        e = e.u32(i as u32).u32(v);
    }
    mensaje(COMP_FIJAR_VALOR, &e.fin())
}

/// `CTX_SAVE`: el DSP va a perder la energía.
pub fn guardar_contexto() -> Vec<u8> {
    mensaje(PM_GUARDAR, &Escritor::nuevo().u32(28).ceros(24).u32(0).u32(0).ceros(32).fin())
}

pub fn habilitar_nucleos(mascara: u32) -> Vec<u8> {
    mensaje(PM_NUCLEOS, &mascara.to_le_bytes())
}

/// `PM_GATE`, para entrar o salir de D0i3.
pub fn puerta(banderas: u32) -> Vec<u8> {
    mensaje(PM_PUERTA, &Escritor::nuevo().u32(banderas).ceros(20).fin())
}

// --- Lo que manda el DSP ---------------------------------------------------------------------------

/// El mensaje de arranque del firmware.
#[derive(Clone, Debug, Default)]
pub struct FwListo {
    /// Desplazamientos de los buzones en la ventana de la memoria compartida.
    pub buzon_dsp: u32,
    pub buzon_anfitrion: u32,
    pub largo_dsp: u32,
    pub largo_anfitrion: u32,
    pub version: (u16, u16, u16, u16),
    pub etiqueta: String,
    pub abi: u32,
}

pub fn leer_fw_listo(m: &[u8]) -> Result<FwListo, Fallo> {
    if u32_en(m, 4) != GLB_FW_LISTO || m.len() < 68 {
        return Err(Fallo::protocolo(format!("se esperaba FW_READY y llegó {:#010x}", u32_en(m, 4))));
    }
    let medio = |en: usize| (u32_en(m, en) as u16, (u32_en(m, en) >> 16) as u16);
    let (mayor, menor) = medio(28);
    let (micro, obra) = medio(32);
    // Fecha (12), hora (10) y etiqueta (6).
    let etiqueta = m.get(58..64).unwrap_or(&[]);
    let fin = etiqueta.iter().position(|&c| c == 0).unwrap_or(etiqueta.len());
    Ok(FwListo {
        buzon_dsp: u32_en(m, 8),
        buzon_anfitrion: u32_en(m, 12),
        largo_dsp: u32_en(m, 16),
        largo_anfitrion: u32_en(m, 20),
        version: (mayor, menor, micro, obra),
        etiqueta: String::from_utf8_lossy(&etiqueta[..fin]).into_owned(),
        abi: u32_en(m, 64),
    })
}

/// Un aviso que el DSP manda por su cuenta.
#[derive(Debug)]
pub enum Aviso {
    Posicion { comp_id: u32 },
    Xrun { comp_id: u32 },
    Traza,
    Otro(u32),
}

pub fn leer_aviso(m: &[u8]) -> Aviso {
    let cmd = u32_en(m, 4);
    match cmd & 0xffff_0000 {
        FLUJO_POSICION => Aviso::Posicion { comp_id: cmd & 0xffff },
        FLUJO_XRUN => Aviso::Xrun { comp_id: cmd & 0xffff },
        _ if cmd & 0xf000_0000 == GLB_TRAZA => Aviso::Traza,
        _ => Aviso::Otro(cmd),
    }
}

/// `true` si es la respuesta a una orden nuestra.
pub fn es_respuesta(m: &[u8]) -> bool {
    u32_en(m, 4) & 0xf000_0000 == GLB_RESPUESTA
}
