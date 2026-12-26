//! Lo que comparten las capas: leer bytes ajenos sin salirse, direcciones,
//! UUID y números de enlace.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Lee de principio a fin un trozo que llegó de fuera; nunca se pasa.
#[derive(Clone, Copy)]
pub struct Lector<'a>(&'a [u8]);

impl<'a> Lector<'a> {
    pub fn nuevo(datos: &'a [u8]) -> Lector<'a> {
        Lector(datos)
    }

    pub fn resto(&self) -> &'a [u8] {
        self.0
    }

    pub fn quedan(&self) -> usize {
        self.0.len()
    }

    pub fn vacio(&self) -> bool {
        self.0.is_empty()
    }

    pub fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let (este, sigue) = self.0.split_at_checked(n)?;
        self.0 = sigue;
        Some(este)
    }

    pub fn arreglo<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N)?.try_into().ok()
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.arreglo::<1>().map(|b| b[0])
    }

    pub fn u16(&mut self) -> Option<u16> {
        self.arreglo().map(u16::from_le_bytes)
    }

    pub fn u24(&mut self) -> Option<u32> {
        self.arreglo::<3>().map(|b| u32::from_le_bytes([b[0], b[1], b[2], 0]))
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.arreglo().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Option<u64> {
        self.arreglo().map(u64::from_le_bytes)
    }

    /// Los enteros de SDP van con el byte más significativo primero.
    pub fn be16(&mut self) -> Option<u16> {
        self.arreglo().map(u16::from_be_bytes)
    }

    pub fn be32(&mut self) -> Option<u32> {
        self.arreglo().map(u32::from_be_bytes)
    }
}

/// Dos bytes en orden del aire como `u16`; 0 si no están.
pub fn u16_en(datos: &[u8], desde: usize) -> u16 {
    match datos.get(desde..desde.saturating_add(2)) {
        Some([a, b]) => u16::from_le_bytes([*a, *b]),
        _ => 0,
    }
}

/// Junta trozos en un vector.
pub fn juntar(partes: &[&[u8]]) -> Vec<u8> {
    let mut v = Vec::with_capacity(partes.iter().map(|p| p.len()).sum());
    for p in partes {
        v.extend_from_slice(p);
    }
    v
}

/// Qué clase de dirección es.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TipoDireccion {
    /// La de BR/EDR.
    Bredr,
    /// LE pública.
    Publica,
    /// LE al azar (estática, resoluble o no).
    Aleatoria,
}

impl TipoDireccion {
    /// El byte de tipo de los eventos y órdenes de LE.
    pub fn le(self) -> u8 {
        u8::from(self == TipoDireccion::Aleatoria)
    }

    /// De un byte de tipo de LE; 2 y 3 son direcciones de identidad que resolvió
    /// el controlador Bluetooth.
    pub fn de_le(b: u8) -> TipoDireccion {
        if b & 1 != 0 { TipoDireccion::Aleatoria } else { TipoDireccion::Publica }
    }
}

/// La dirección de un aparato, con los bytes en el orden del aire (el último es
/// el que se escribe primero).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Direccion {
    pub bytes: [u8; 6],
    pub tipo: TipoDireccion,
}

impl Direccion {
    pub fn nueva(bytes: [u8; 6], tipo: TipoDireccion) -> Direccion {
        Direccion { bytes, tipo }
    }

    pub fn es_le(self) -> bool {
        self.tipo != TipoDireccion::Bredr
    }

    /// De `AA:BB:CC:DD:EE:FF`.
    pub fn leer(texto: &str, tipo: TipoDireccion) -> Option<Direccion> {
        let mut bytes = [0u8; 6];
        let mut partes = texto.split(':');
        for lugar in bytes.iter_mut().rev() {
            let p = partes.next()?;
            if p.len() != 2 {
                return None;
            }
            *lugar = u8::from_str_radix(p, 16).ok()?;
        }
        partes.next().is_none().then_some(Direccion { bytes, tipo })
    }

    /// Privada resoluble: cambia cada tanto y se reconoce con la IRK.
    pub fn resoluble(self) -> bool {
        self.tipo == TipoDireccion::Aleatoria && self.bytes[5] & 0xc0 == 0x40
    }
}

impl fmt::Display for Direccion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.bytes;
        write!(f, "{g:02X}:{e:02X}:{d:02X}:{c:02X}:{b:02X}:{a:02X}")
    }
}

/// Un UUID de 128 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Uuid(pub u128);

/// El UUID base de Bluetooth, sobre el que van los cortos.
const BASE: u128 = 0x00000000_0000_1000_8000_00805f9b34fb;

impl Uuid {
    pub const fn de16(corto: u16) -> Uuid {
        Uuid(BASE | (corto as u128) << 96)
    }

    pub const fn de32(corto: u32) -> Uuid {
        Uuid(BASE | (corto as u128) << 96)
    }

    /// El número corto, si es de los del SIG de 16 bits.
    pub fn corto(self) -> Option<u16> {
        let alto = self.0 >> 96;
        (self.0 & ((1 << 96) - 1) == BASE && alto <= 0xffff).then_some(alto as u16)
    }

    /// Como lo lleva ATT: 2 o 16 bytes, menos significativo primero.
    pub fn a_att(self) -> Vec<u8> {
        match self.corto() {
            Some(c) => c.to_le_bytes().to_vec(),
            None => self.0.to_le_bytes().to_vec(),
        }
    }

    pub fn de_att(b: &[u8]) -> Option<Uuid> {
        match b.len() {
            2 => Some(Uuid::de16(u16::from_le_bytes(b.try_into().ok()?))),
            4 => Some(Uuid::de32(u32::from_le_bytes(b.try_into().ok()?))),
            16 => Some(Uuid(u128::from_le_bytes(b.try_into().ok()?))),
            _ => None,
        }
    }

    pub fn texto(self) -> String {
        match self.corto() {
            Some(c) => alloc::format!("{c:04x}"),
            None => {
                let x = self.0;
                alloc::format!(
                    "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
                    (x >> 96) as u32,
                    (x >> 80) as u16,
                    (x >> 64) as u16,
                    (x >> 48) as u16,
                    x as u64 & 0xffff_ffff_ffff
                )
            }
        }
    }
}
