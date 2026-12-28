//! Lo que UVD necesita de cada cuadro según la norma: la descripción que va en
//! el mensaje, las listas de escalado, los trozos del flujo que se le pasan y
//! la memoria de referencias y de contexto que pide. Cada norma recuerda aquí
//! lo de las imágenes de referencia que el cliente nombra.

pub mod h264;
pub mod h265;
pub mod mpeg2;
pub mod mpeg4;
pub mod vc1;

use alloc::vec::Vec;

use controlador::Causa;
use controlador::fallo::Fallo;

use super::uvd::Generacion;
use crate::chip::Chip;

/// El número de cada norma en el mensaje de UVD.
pub const TIPO_H264: u32 = 0;
pub const TIPO_VC1: u32 = 1;
pub const TIPO_MPEG2: u32 = 3;
pub const TIPO_MPEG4: u32 = 4;
/// H.264 desde Tonga, con las listas de escalado en su tabla.
pub const TIPO_H264_RAPIDO: u32 = 7;
pub const TIPO_H265: u32 = 0x10;

/// Lo que no depende del flujo.
#[derive(Clone, Copy)]
pub struct Condiciones {
    pub chip: Chip,
    pub generacion: Generacion,
    /// El destino es P010.
    pub diez_bits: bool,
}

/// Un cuadro listo para mandar.
pub struct Cuadro {
    pub tipo: u32,
    /// El tamaño codificado, en píxeles.
    pub ancho: u32,
    pub alto: u32,
    /// La parte del mensaje propia de la norma.
    pub cuerpo: Vec<u8>,
    /// La tabla de escalado que va aparte (H.264 rápido y H.265).
    pub tabla: Option<Vec<u8>>,
    /// Los trozos del flujo, cada uno con su código de inicio.
    pub datos: Vec<u8>,
    /// Bytes de la memoria de referencias y de la de contexto.
    pub dpb: u64,
    pub contexto: u64,
    /// Si no necesita ninguna imagen anterior.
    pub clave: bool,
}

/// Escribe los campos de una estructura del mensaje, en orden.
#[derive(Default)]
pub struct Campos(pub Vec<u8>);

impl Campos {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }

    pub fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    pub fn bytes(&mut self, v: &[u8]) {
        self.0.extend_from_slice(v);
    }
}

/// Junta unidades del flujo, cada una con su código de inicio.
pub fn con_inicio<'a>(unidades: impl Iterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut salida = Vec::new();
    for u in unidades {
        salida.extend_from_slice(&[0, 0, 1]);
        salida.extend_from_slice(u);
    }
    salida
}

/// Un flujo que no se pudo leer o que pide algo que el chip no hace.
pub fn flujo_malo(que: &str) -> Fallo {
    Fallo::nuevo(Causa::Argumento, que)
}

pub fn sin_soporte(que: &str) -> Fallo {
    Fallo::no_soportado(que)
}

/// Tamaño de una imagen 4:2:0 de la memoria de referencias, con el paso a 16.
pub fn imagen(ancho: u32, alto: u32) -> u64 {
    let ancho = u64::from(ancho).next_multiple_of(16);
    let alto = u64::from(alto).next_multiple_of(16);
    (ancho * alto * 3 / 2).next_multiple_of(1024)
}

/// Macrobloques a lo ancho y a lo alto (lo alto, par).
pub fn macrobloques(ancho: u32, alto: u32) -> (u64, u64) {
    (u64::from(ancho.div_ceil(16)), u64::from(alto.div_ceil(16)).next_multiple_of(2))
}

/// Las posiciones en raster del recorrido en zigzag de un bloque de 8×8.
pub const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55,
    62, 63,
];

/// El recorrido alterno de MPEG-2.
pub const ALTERNO: [u8; 64] = [
    0, 8, 16, 24, 1, 9, 2, 10, 17, 25, 32, 40, 48, 56, 57, 49, 41, 33, 26, 18, 3, 11, 4, 12, 19, 27, 34, 42, 50, 58, 35, 43,
    51, 59, 20, 28, 5, 13, 6, 14, 21, 29, 36, 44, 52, 60, 37, 45, 53, 61, 22, 30, 7, 15, 23, 31, 38, 46, 54, 62, 39, 47, 55,
    63,
];

/// Cuántas imágenes recientes recuerdan MPEG-2 y MPEG-4.
const RECIENTES: usize = 32;

/// MPEG-2 y MPEG-4 nombran las referencias por el número de orden en que se
/// decodificaron.
#[derive(Default)]
pub struct Numeradas {
    /// Cada búfer con el número de su último cuadro.
    bufers: Vec<(u32, u32)>,
    cuenta: u32,
}

impl Numeradas {
    pub fn olvidar(&mut self) {
        self.bufers.clear();
    }

    /// El número del cuadro que se va a decodificar en `destino`.
    pub fn anotar(&mut self, destino: u32) -> u32 {
        self.cuenta = self.cuenta.wrapping_add(1);
        self.bufers.retain(|b| b.0 != destino);
        if self.bufers.len() >= RECIENTES {
            self.bufers.remove(0);
        }
        self.bufers.push((destino, self.cuenta));
        self.cuenta
    }

    /// Los números de la referencia anterior y de la posterior, que el
    /// firmware quiere entre los seis últimos. Se piden antes de anotar el
    /// cuadro nuevo.
    pub fn referencias(&self, referencias: &[u32]) -> Result<[u32; 2], Fallo> {
        // Si falta una, la más reciente.
        let ultimo = self.cuenta.max(1);
        let primero = self.cuenta.saturating_add(1).max(6) - 6;
        let mut salida = [ultimo; 2];
        for (hueco, bufer) in salida.iter_mut().zip(referencias) {
            let numero = self
                .bufers
                .iter()
                .find(|b| b.0 == *bufer)
                .map(|b| b.1)
                .ok_or_else(|| flujo_malo("se nombra como referencia un búfer que no se decodificó"))?;
            *hueco = numero.clamp(primero, ultimo);
        }
        Ok(salida)
    }
}
