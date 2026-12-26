//! La dirección del aparato y el CRC con que los chips indexan sus filtros.

use alloc::format;
use alloc::string::String;

use biblioteca::llamada::azar_obtener;
use biblioteca::tiempo::monotonico;

/// Ni ceros, ni todo unos, ni de grupo.
pub fn valida(mac: &[u8; 6]) -> bool {
    mac[0] & 1 == 0 && *mac != [0; 6] && *mac != [0xff; 6]
}

pub fn texto(mac: &[u8; 6]) -> String {
    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", mac[0], mac[1], mac[2], mac[3], mac[4], mac[5])
}

/// Una local al azar, para el chip que no trae ninguna.
pub fn al_azar() -> [u8; 6] {
    let mut mac = [0u8; 6];
    if azar_obtener(&mut mac).is_err() {
        mac.copy_from_slice(&(monotonico() as u64).to_le_bytes()[..6]);
    }
    mac[0] = (mac[0] & 0xfc) | 0x02;
    mac
}

/// Los 6 bytes que dan dos registros: los primeros cuatro y los dos últimos, en
/// el orden en que están en la trama.
pub fn de_palabras(bajo: u32, alto: u16) -> [u8; 6] {
    let b = bajo.to_le_bytes();
    let a = alto.to_le_bytes();
    [b[0], b[1], b[2], b[3], a[0], a[1]]
}

/// El CRC-32 de Ethernet reflejado, sin la inversión final.
pub fn crc_le(datos: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &b in datos {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    crc
}

/// El mismo, con los bits en orden contrario (el de los filtros de casi todos).
pub fn crc_be(datos: &[u8]) -> u32 {
    crc_le(datos).reverse_bits()
}
