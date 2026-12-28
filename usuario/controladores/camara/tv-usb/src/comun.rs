//! Lo que comparten los puentes: las peticiones de fabricante, el bus I²C que
//! hay detrás de cada uno y las esperas.

use alloc::format;

use controlador::buses::usb::{AparatoUsb, Pedido, tipo};
use controlador::{Causa, Fallo};

/// Lo que se espera a una petición de control.
const PLAZO_MS: u32 = 1000;

/// Petición de fabricante hacia el equipo, que ha de contestar entera.
pub fn leer(u: &dyn AparatoUsb, pedido: u8, valor: u16, indice: u16, destino: &mut [u8]) -> Result<(), Fallo> {
    let p = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido, valor, indice };
    let n = u.control_entrada(p, destino, PLAZO_MS)?;
    if n != destino.len() {
        return Err(Fallo::protocolo(format!(
            "el aparato contestó {n} de {} bytes (petición {pedido}, valor {valor:#06x}, índice {indice:#06x})",
            destino.len()
        )));
    }
    Ok(())
}

pub fn escribir(u: &dyn AparatoUsb, pedido: u8, valor: u16, indice: u16, datos: &[u8]) -> Result<(), Fallo> {
    let p = Pedido { tipo: tipo::FABRICANTE | tipo::APARATO, pedido, valor, indice };
    u.control_salida(p, datos, PLAZO_MS)
}

/// El maestro I²C de un puente. Las direcciones son de 7 bits.
pub trait Bus {
    fn enviar(&mut self, dir: u8, datos: &[u8]) -> Result<(), Fallo>;
    fn pedir(&mut self, dir: u8, destino: &mut [u8]) -> Result<(), Fallo>;
    /// Escribe el número de un registro y lee desde él.
    fn preguntar(&mut self, dir: u8, registro: u8, destino: &mut [u8]) -> Result<(), Fallo> {
        self.preguntar_largo(dir, &[registro], destino)
    }
    /// Como `preguntar`, con un número de registro de varios bytes.
    fn preguntar_largo(&mut self, dir: u8, registro: &[u8], destino: &mut [u8]) -> Result<(), Fallo> {
        self.enviar(dir, registro)?;
        self.pedir(dir, destino)
    }
}

/// Un parámetro que este aparato no recibe.
pub fn argumento(que: impl Into<alloc::string::String>) -> Fallo {
    Fallo::nuevo(Causa::Argumento, que)
}

/// log10(x) en partes de 2^24, para x ≥ 1.
pub fn log10_q24(x: u32) -> u32 {
    let entero = 31u32.saturating_sub(x.leading_zeros());
    let mut m = (u64::from(x) << 30) >> entero;
    let mut fraccion = 0u32;
    for i in (0..24).rev() {
        m = (m * m) >> 30;
        if m >= 1 << 31 {
            m >>= 1;
            fraccion |= 1 << i;
        }
    }
    let log2 = u64::from(entero << 24 | fraccion);
    // log10(2) en partes de 2^24.
    ((log2 * 5_050_445) >> 24) as u32
}

/// 10000·log10(x): con x una razón de potencias, milésimas de dB.
pub fn decibelios(x: u32) -> i64 {
    (i64::from(log10_q24(x.max(1))) * 10_000) >> 24
}
