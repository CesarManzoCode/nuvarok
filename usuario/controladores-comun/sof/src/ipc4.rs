//! IPC 4 de SOF: dos palabras de cabecera (primaria y extensión) y los datos en
//! el buzón.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::fallo::Causa;
use controlador::{Con, Fallo};

use crate::bytes::Escritor;
use crate::buzon::{Buzon, Respuesta4};

const MODULO: u32 = 1 << 30;
const RESPUESTA: u32 = 1 << 29;

const GLB_CREAR_TUBERIA: u32 = 17 << 24;
const GLB_BORRAR_TUBERIA: u32 = 18 << 24;
const GLB_ESTADO_TUBERIA: u32 = 19 << 24;
const GLB_AVISO: u32 = 27;

const MOD_INICIAR: u32 = MODULO;
const MOD_CONFIG_GRANDE_GET: u32 = MODULO | (3 << 24);
const MOD_CONFIG_GRANDE_SET: u32 = MODULO | (4 << 24);
const MOD_UNIR: u32 = MODULO | (5 << 24);
const MOD_SEPARAR: u32 = MODULO | (6 << 24);
const MOD_SET_DX: u32 = MODULO | (7 << 24);
const MOD_SET_D0IX: u32 = MODULO | (8 << 24);
const MOD_BORRAR: u32 = MODULO | (11 << 24);

/// El parámetro `HW_CONFIG_GET` y `FW_CONFIG` del firmware base.
pub const PARAM_FW_CONFIG: u32 = 7;

/// Estados de una tubería.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Estado {
    Reiniciada = 2,
    Pausada = 3,
    Corriendo = 4,
}

/// Manda y comprueba el estado de la respuesta.
pub fn pedir(b: &mut dyn Buzon, primario: u32, extension: u32, datos: &[u8], respuesta_max: usize) -> Result<Respuesta4, Fallo> {
    let r = b.pedir4(primario, extension, datos, respuesta_max)?;
    let estado = r.primario & 0x00ff_ffff;
    if estado != 0 {
        return Err(Fallo::nuevo(
            Causa::Rechazado,
            format!("el DSP rechazó {} ({:#010x}, {:#010x}) con el estado {}", nombre(primario), primario, extension, estado),
        ));
    }
    Ok(r)
}

fn nombre(primario: u32) -> String {
    let tipo = (primario >> 24) & 0x1f;
    let s: &str = if primario & MODULO != 0 {
        match tipo {
            0 => "INIT_INSTANCE",
            3 => "LARGE_CONFIG_GET",
            4 => "LARGE_CONFIG_SET",
            5 => "BIND",
            6 => "UNBIND",
            7 => "SET_DX",
            8 => "SET_D0IX",
            11 => "DELETE_INSTANCE",
            _ => "un mensaje de módulo",
        }
    } else {
        match tipo {
            17 => "CREATE_PIPELINE",
            18 => "DELETE_PIPELINE",
            19 => "SET_PIPELINE_STATE",
            _ => "un mensaje global",
        }
    };
    String::from(s)
}

pub fn crear_tuberia(b: &mut dyn Buzon, instancia: u32, prioridad: u32, paginas: u32, bajo_consumo: bool, nucleo: u32) -> Result<(), Fallo> {
    let p = GLB_CREAR_TUBERIA | ((instancia & 0xff) << 16) | ((prioridad & 0x1f) << 11) | (paginas & 0x7ff);
    let e = u32::from(bajo_consumo) | ((nucleo & 0xf) << 20);
    pedir(b, p, e, &[], 0).map(|_| ()).con("crear la tubería")
}

pub fn borrar_tuberia(b: &mut dyn Buzon, instancia: u32) -> Result<(), Fallo> {
    pedir(b, GLB_BORRAR_TUBERIA | ((instancia & 0xff) << 16), 0, &[], 0).map(|_| ())
}

pub fn estado_tuberia(b: &mut dyn Buzon, instancia: u32, estado: Estado) -> Result<(), Fallo> {
    let p = GLB_ESTADO_TUBERIA | ((instancia & 0xff) << 16) | estado as u32;
    pedir(b, p, 0, &[], 0).map(|_| ())
}

fn modulo(tipo: u32, id: u16, instancia: u8) -> u32 {
    tipo | (u32::from(instancia) << 16) | u32::from(id)
}

/// `INIT_INSTANCE` con sus datos de configuración.
pub fn iniciar_instancia(b: &mut dyn Buzon, id: u16, instancia: u8, tuberia: u32, nucleo: u32, datos: &[u8]) -> Result<(), Fallo> {
    let extension = ((datos.len() as u32 / 4) & 0xffff) | ((tuberia & 0xff) << 16) | ((nucleo & 0xf) << 24);
    pedir(b, modulo(MOD_INICIAR, id, instancia), extension, datos, 0).map(|_| ())
}

pub fn borrar_instancia(b: &mut dyn Buzon, id: u16, instancia: u8) -> Result<(), Fallo> {
    pedir(b, modulo(MOD_BORRAR, id, instancia), 0, &[], 0).map(|_| ())
}

/// Un extremo de una unión: módulo, instancia y su cola.
#[derive(Clone, Copy, Debug)]
pub struct Extremo {
    pub id: u16,
    pub instancia: u8,
    pub cola: u8,
}

fn union_(b: &mut dyn Buzon, tipo: u32, origen: Extremo, destino: Extremo) -> Result<(), Fallo> {
    let e = u32::from(destino.id)
        | (u32::from(destino.instancia) << 16)
        | ((u32::from(destino.cola) & 7) << 24)
        | ((u32::from(origen.cola) & 7) << 27);
    pedir(b, modulo(tipo, origen.id, origen.instancia), e, &[], 0).map(|_| ())
}

pub fn unir(b: &mut dyn Buzon, origen: Extremo, destino: Extremo) -> Result<(), Fallo> {
    union_(b, MOD_UNIR, origen, destino)
}

pub fn separar(b: &mut dyn Buzon, origen: Extremo, destino: Extremo) -> Result<(), Fallo> {
    union_(b, MOD_SEPARAR, origen, destino)
}

/// Escribe un parámetro grande de un módulo (en una sola pieza).
pub fn config_grande(b: &mut dyn Buzon, id: u16, instancia: u8, parametro: u32, datos: &[u8]) -> Result<(), Fallo> {
    let extension = (datos.len() as u32 & 0x000f_ffff) | ((parametro & 0xff) << 20) | (1 << 28) | (1 << 29);
    pedir(b, modulo(MOD_CONFIG_GRANDE_SET, id, instancia), extension, datos, 0).map(|_| ())
}

/// Lee un parámetro grande de un módulo.
pub fn leer_config_grande(b: &mut dyn Buzon, id: u16, instancia: u8, parametro: u32, largo: usize) -> Result<Vec<u8>, Fallo> {
    let extension = (largo as u32 & 0x000f_ffff) | ((parametro & 0xff) << 20) | (1 << 28) | (1 << 29);
    Ok(pedir(b, modulo(MOD_CONFIG_GRANDE_GET, id, instancia), extension, &[], largo)?.datos)
}

/// Enciende o apaga núcleos del DSP (`SET_DX` al firmware base).
pub fn fijar_dx(b: &mut dyn Buzon, mascara: u32, encendidos: u32) -> Result<(), Fallo> {
    let d = Escritor::nuevo().u32(mascara).u32(encendidos).fin();
    pedir(b, MOD_SET_DX, 0, &d, 0).map(|_| ())
}

/// Entra o sale de D0i3 (`SET_D0IX` al firmware base).
pub fn fijar_d0ix(b: &mut dyn Buzon, banderas: u32) -> Result<(), Fallo> {
    pedir(b, MOD_SET_D0IX, banderas, &[], 0).map(|_| ())
}

/// Lo que dice una cabecera que llega del DSP.
#[derive(Debug)]
pub enum Entrante {
    Respuesta,
    FwListo,
    /// Un recurso avisa de un problema (subdesbordamiento, error de proceso).
    Recurso,
    Excepcion,
    Otro(u32),
}

pub fn clasificar(primario: u32) -> Entrante {
    if (primario >> 24) & 0x1f == GLB_AVISO && primario & MODULO == 0 {
        return match (primario >> 16) & 0xff {
            8 => Entrante::FwListo,
            5 => Entrante::Recurso,
            10 => Entrante::Excepcion,
            otro => Entrante::Otro(otro),
        };
    }
    if primario & RESPUESTA != 0 {
        return Entrante::Respuesta;
    }
    Entrante::Otro(primario)
}

// --- Formatos -------------------------------------------------------------------------------------

/// `sof_ipc4_audio_format`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Formato {
    pub frecuencia: u32,
    /// Bits que ocupa cada muestra.
    pub contenedor: u32,
    pub mapa: u32,
    pub configuracion: u32,
    pub intercalado: u32,
    /// Canales en 7:0, bits válidos en 15:8 y tipo de muestra en 23:16.
    pub fmt: u32,
}

impl Formato {
    pub fn canales(&self) -> u32 {
        self.fmt & 0xff
    }

    pub fn validos(&self) -> u32 {
        (self.fmt >> 8) & 0xff
    }

    pub fn escribir(&self, e: Escritor) -> Escritor {
        e.u32(self.frecuencia)
            .u32(self.contenedor)
            .u32(self.mapa)
            .u32(self.configuracion)
            .u32(self.intercalado)
            .u32(self.fmt)
    }

    /// El formato entrelazado más común para esos parámetros, por si la
    /// topología no trae uno.
    pub fn entero(frecuencia: u32, contenedor: u32, validos: u32, canales: u32) -> Formato {
        // Mono: centro; estéreo: izquierda y derecha; el resto, en orden.
        let (mapa, configuracion) = match canales {
            1 => (0xffff_fff0, 0),
            2 => (0xffff_ff10, 1),
            4 => (0xffff_3210, 5),
            6 => (0xfff5_4210 | 0x3000, 8),
            8 => (0x7654_3210, 12),
            _ => (0xffff_ff10, 1),
        };
        let tipo = if contenedor == 32 && validos == 24 { 1 } else { 0 };
        Formato { frecuencia, contenedor, mapa, configuracion, intercalado: 0, fmt: canales | (validos << 8) | (tipo << 16) }
    }
}
