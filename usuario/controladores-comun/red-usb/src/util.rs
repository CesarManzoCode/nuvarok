//! Cuentas que comparten los chips: MAC, tablas de dispersión y lecturas de
//! bytes sin salirse.

use biblioteca::llamada::azar_obtener;
use controlador::modulo::Diario;

/// `true` si sirve como dirección propia: ni de grupo ni ceros.
pub fn mac_valida(mac: &[u8; 6]) -> bool {
    mac[0] & 1 == 0 && *mac != [0; 6]
}

/// La del chip si sirve; si no, una local al azar, y queda dicho.
pub fn mac_o_azar(leida: Option<[u8; 6]>, diario: &mut Diario) -> [u8; 6] {
    if let Some(m) = leida.filter(mac_valida) {
        return m;
    }
    let mut m = [0u8; 6];
    if azar_obtener(&mut m).is_err() {
        m = [0, 0x4e, 0x55, 0x56, 0x41, 0x52];
    }
    m[0] = (m[0] & 0xfc) | 0x02;
    diario.avisar(alloc::format!("el chip no dio una MAC válida ({:02x?}); se usa una local al azar {:02x?}", leida, m));
    m
}

/// Una MAC escrita como doce dígitos hexadecimales (el texto de CDC).
pub fn mac_de_texto(t: &str) -> Option<[u8; 6]> {
    let d: alloc::vec::Vec<u8> = t.chars().filter_map(|c| c.to_digit(16).map(|v| v as u8)).collect();
    if d.len() != 12 {
        return None;
    }
    let mut m = [0u8; 6];
    for (b, p) in m.iter_mut().zip(d.chunks_exact(2)) {
        *b = p[0] << 4 | p[1];
    }
    Some(m)
}

/// El CRC-32 de Ethernet reflejado, sin la inversión final.
pub fn crc32_le(datos: &[u8]) -> u32 {
    let mut c = u32::MAX;
    for &b in datos {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ if c & 1 != 0 { 0xedb8_8320 } else { 0 };
        }
    }
    c
}

/// El mismo polinomio sin reflejar, el bit bajo de cada byte primero.
pub fn crc32_be(datos: &[u8]) -> u32 {
    crc32_le(datos).reverse_bits()
}

/// Tabla de dispersión de multidifusión de 64 bits: el bit lo da `indice(mac)`.
pub fn tabla64(grupos: &[[u8; 6]], indice: impl Fn(&[u8; 6]) -> u32) -> [u8; 8] {
    let mut t = [0u8; 8];
    for g in grupos {
        let i = (indice(g) & 63) as usize;
        t[i >> 3] |= 1 << (i & 7);
    }
    t
}

pub fn le16(b: &[u8], d: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*b.get(d..)?.first_chunk()?))
}

pub fn le32(b: &[u8], d: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*b.get(d..)?.first_chunk()?))
}

pub fn be16(b: &[u8], d: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*b.get(d..)?.first_chunk()?))
}

pub fn seis(b: &[u8], d: usize) -> Option<[u8; 6]> {
    b.get(d..)?.first_chunk().copied()
}

/// Rellena con ceros hasta un múltiplo de `a`.
pub fn alinear(v: &mut alloc::vec::Vec<u8>, a: usize) {
    let n = v.len().next_multiple_of(a.max(1));
    v.resize(n, 0);
}
