//! Decodificación y codificación de video por el aparato.
//!
//! El módulo recibe el flujo ya partido en cuadros con sus cabeceras leídas por
//! quien pide: aquí cruza lo que toda norma tiene en común, y lo propio de cada
//! una (listas de referencia, matrices, probabilidades) lo saca el módulo de
//! los bytes de las cabeceras, que siempre van en el flujo.

use alloc::vec::Vec;

use super::tipos::{Formato, Zona2d};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Norma {
    Mpeg2,
    Mpeg4,
    Vc1,
    H264,
    H265,
    H266,
    Vp8,
    Vp9,
    Av1,
    Jpeg,
}

/// Una norma que el aparato sabe leer o escribir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapacidadCodec {
    pub norma: Norma,
    /// `true` escribe, `false` lee.
    pub codifica: bool,
    pub ancho_maximo: u32,
    pub alto_maximo: u32,
    /// 8, 10 o 12.
    pub bits: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct PedidoCodec {
    pub norma: Norma,
    pub codifica: bool,
    pub ancho: u32,
    pub alto: u32,
    pub formato: Formato,
    /// Cuadros de referencia que guarda, como mucho.
    pub referencias: u8,
    pub tasa: Option<Tasa>,
}

/// Cuánto debe ocupar lo que se codifica.
#[derive(Clone, Copy, Debug)]
pub enum Tasa {
    /// El cuantizador de siempre.
    Fija { cuantizador: u8 },
    Constante { bits_por_segundo: u32 },
    Variable { bits_por_segundo: u32, maximo: u32 },
}

/// Un cuadro por decodificar.
#[derive(Clone, Copy, Debug)]
pub struct Decodificar<'a> {
    /// Los bytes de un cuadro, con las cabeceras que lo preceden.
    pub datos: &'a [u8],
    /// Dónde queda, en un búfer con la forma del códec.
    pub destino: u32,
    /// Los búferes con los cuadros que todavía pueden ser referencia; los que
    /// no están ya se pueden pisar.
    pub referencias: &'a [u32],
}

/// Un cuadro por codificar.
#[derive(Clone, Copy, Debug)]
pub struct Codificar {
    pub origen: u32,
    pub zona: Zona2d,
    /// Que se pueda empezar a leer desde él.
    pub clave: bool,
}

/// Un cuadro ya codificado.
#[derive(Clone, Debug, Default)]
pub struct Codificado {
    pub datos: Vec<u8>,
    pub clave: bool,
}
