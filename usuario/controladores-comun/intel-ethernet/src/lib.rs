//! Lo que comparten los módulos de Ethernet de Intel (`ixgbe`, `ixgbevf`,
//! `i40e`, `ice`, `iavf`): las colas de envío y recepción con sus formatos de
//! descriptor, las colas de administración de la serie 700 en adelante, y la
//! parte de la familia `red` que no depende del chip (`Tarjeta`).

#![no_std]

extern crate alloc;

pub mod adminq;
pub mod colas;
pub mod contadores;
pub mod formatos;
pub mod tarjeta;
pub mod tramas;

use alloc::format;
use alloc::string::String;

use biblioteca::llamada::azar_obtener;

/// Una dirección que sirve como propia: ni ceros ni de grupo.
pub fn mac_valida(m: &[u8; 6]) -> bool {
    *m != [0; 6] && m[0] & 1 == 0
}

pub fn mac_texto(m: &[u8; 6]) -> String {
    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

/// Una dirección local al azar (bit de administración local, sin el de grupo).
pub fn mac_al_azar() -> [u8; 6] {
    let mut m = [0u8; 6];
    if azar_obtener(&mut m).is_err() {
        let t = biblioteca::tiempo::monotonico().to_le_bytes();
        m.copy_from_slice(&t[..6]);
    }
    m[0] = (m[0] & 0xfc) | 0x02;
    m
}

/// La dirección desde dos registros de 32 bits (los 4 primeros bytes y los 2
/// últimos, en orden de la red).
pub fn mac_de_registros(bajo: u32, alto: u32) -> [u8; 6] {
    let b = bajo.to_le_bytes();
    let a = alto.to_le_bytes();
    [b[0], b[1], b[2], b[3], a[0], a[1]]
}

pub fn mac_a_registros(m: &[u8; 6]) -> (u32, u32) {
    (u32::from_le_bytes([m[0], m[1], m[2], m[3]]), u32::from(u16::from_le_bytes([m[4], m[5]])))
}

/// Llena `destino` con bytes al azar (claves de RSS).
pub fn azar(destino: &mut [u8]) {
    if azar_obtener(destino).is_err() {
        let mut x = biblioteca::tiempo::monotonico() as u64 | 1;
        for b in destino {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = x as u8;
        }
    }
}
