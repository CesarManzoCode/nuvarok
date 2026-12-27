//! Los aparatos que el módulo usb-masa trata de un modo propio: los que hay que
//! cambiar de modo (`modo_tabla`) y los que piden algo antes de la primera orden.
//! El servicio `usb` se los deja por esta misma lista (I-104, I-129).

use crate::modo_tabla::TABLA;

/// Qué texto tiene que llevar el aparato para que la fila sea la suya: varios
/// comparten identificador.
#[derive(Clone, Copy, Debug)]
pub enum Filtro {
    Ninguno,
    UsbFabricante(&'static str),
    UsbProducto(&'static str),
    ScsiFabricante(&'static str),
    ScsiModelo(&'static str),
    ScsiRevision(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub enum Cambio {
    /// La expulsión de la norma a las unidades 0 y 1, y lo que se agregue.
    Expulsar(&'static [&'static [u8; 31]]),
    /// CBW propios, en orden.
    Mensajes(&'static [&'static [u8; 31]]),
    Huawei,
    HuaweiAlterno,
    HuaweiAntiguo,
    Option,
    Sierra,
}

const fn cifra(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => panic!("cifra que no es hexadecimal"),
    }
}

/// Los 31 bytes de un CBW escrito en 62 cifras (se evalúa al compilar).
pub const fn hex(texto: &[u8]) -> [u8; 31] {
    assert!(texto.len() == 62, "un CBW son 31 bytes");
    let mut b = [0u8; 31];
    let mut i = 0;
    while i < 31 {
        b[i] = cifra(texto[2 * i]) << 4 | cifra(texto[2 * i + 1]);
        i += 1;
    }
    b
}

/// Lo que un aparato pide antes de la primera orden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preparacion {
    /// Puentes SCM/Shuttle eUSCSI: modo de varios objetivos.
    Euscsi,
    /// Huawei E220 y los suyos: varios puertos.
    PuertosHuawei,
    /// El lector UCR-61S2B enseña sus cuatro ranuras tras una orden propia.
    LectorUcr,
}

pub fn preparacion(fabricante: u16, producto: u16, revision: u16) -> Option<Preparacion> {
    match (fabricante, producto, revision) {
        (0x03f3, 0x0001, _)
        | (0x04e6, 0x0002 | 0x000b | 0x000c, 0x0100)
        | (0x04e6, 0x000f, _)
        | (0x050d, 0x0115, 0x0133)
        | (0x06ca, 0x2003, 0x0100)
        | (0x07af, 0x0004, 0x0100..=0x0133)
        | (0x07af, 0x0005, 0x0100)
        | (0x084b, 0xa001, _)
        | (0x085a, 0x0026 | 0x0028, 0x0100..=0x0133)
        | (0x1645, 0x0007, 0x0100..=0x0133)
        | (0x1822, 0x0001, _)
        | (0x2027, 0xa001, _) => Some(Preparacion::Euscsi),
        (0x12d1, 0x1001 | 0x1003 | 0x1004 | 0x1401..=0x143f, 0) => Some(Preparacion::PuertosHuawei),
        (0x1019, 0x0c55, 0..=0x0110) => Some(Preparacion::LectorUcr),
        _ => None,
    }
}

/// Si a ese aparato lo tiene que atender el módulo.
pub fn es_propio(fabricante: u16, producto: u16, revision: u16) -> bool {
    TABLA.iter().any(|f| (f.0, f.1) == (fabricante, producto)) || preparacion(fabricante, producto, revision).is_some()
}
