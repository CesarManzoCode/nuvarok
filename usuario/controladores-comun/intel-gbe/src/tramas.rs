//! Lo que se hace a una trama antes de dársela al chip: sumas por programa
//! cuando el chip no puede con ese caso, la etiqueta de VLAN y la preparación
//! de un segmento TCP grande.

use alloc::vec::Vec;

/// Suma de complemento a uno (RFC 1071), sin invertir.
pub fn sumar(datos: &[u8], inicial: u32) -> u32 {
    let mut s = u64::from(inicial);
    let mut pares = datos.chunks_exact(2);
    for p in &mut pares {
        s += u64::from(u16::from_be_bytes([p[0], p[1]]));
    }
    if let [u] = pares.remainder() {
        s += u64::from(*u) << 8;
    }
    while s >> 16 != 0 {
        s = (s & 0xffff) + (s >> 16);
    }
    s as u32
}

/// Escribe en `lugar` la suma de `desde` al final (en `lugar` ya está la de la
/// seudocabecera). `false` si no caben en la trama.
pub fn completar_suma(trama: &mut [u8], desde: usize, lugar: usize, udp: bool) -> bool {
    if desde >= trama.len() || lugar < desde || lugar.saturating_add(2) > trama.len() {
        return false;
    }
    let mut s = !(sumar(&trama[desde..], 0) as u16);
    if udp && s == 0 {
        s = u16::MAX;
    }
    trama[lugar..lugar + 2].copy_from_slice(&s.to_be_bytes());
    true
}

/// Mete la etiqueta 802.1Q tras las direcciones.
pub fn poner_vlan(trama: &[u8], tci: u16) -> Vec<u8> {
    let corte = trama.len().min(12);
    let mut v = Vec::with_capacity(trama.len() + 4);
    v.extend_from_slice(&trama[..corte]);
    v.extend_from_slice(&[0x81, 0x00]);
    v.extend_from_slice(&tci.to_be_bytes());
    v.extend_from_slice(&trama[corte..]);
    v
}

/// Las cabeceras de un segmento TCP grande.
#[derive(Clone, Copy, Debug)]
pub struct Cabeceras {
    /// Ethernet (con su etiqueta si va en los datos).
    pub mac: usize,
    pub ip: usize,
    pub tcp: usize,
    pub ipv6: bool,
}

/// Deja la trama como la quiere el chip para partirla: largo de IP y suma de
/// IPv4 en cero, y en la suma de TCP la de la seudocabecera **sin** el largo,
/// que el chip agrega en cada segmento. `None` si no es TCP sobre IP o las
/// cabeceras no caben.
pub fn preparar_segmentado(trama: &mut [u8], desde: usize) -> Option<Cabeceras> {
    let mut mac = 14;
    let mut tipo = u16::from_be_bytes([*trama.get(12)?, *trama.get(13)?]);
    if tipo == 0x8100 {
        mac = 18;
        tipo = u16::from_be_bytes([*trama.get(16)?, *trama.get(17)?]);
    }
    let ipv6 = tipo == 0x86dd;
    if !ipv6 && tipo != 0x0800 {
        return None;
    }
    let ip = desde.checked_sub(mac)?;
    if ip < if ipv6 { 40 } else { 20 } {
        return None;
    }
    let tcp = usize::from(*trama.get(desde.checked_add(12)?)? >> 4) * 4;
    if tcp < 20 || desde.checked_add(tcp)? > trama.len() {
        return None;
    }
    let pseudo;
    if ipv6 {
        trama.get_mut(mac + 4..mac + 6)?.fill(0);
        pseudo = sumar(trama.get(mac + 8..mac + 40)?, 6);
    } else {
        trama.get_mut(mac + 2..mac + 4)?.fill(0);
        trama.get_mut(mac + 10..mac + 12)?.fill(0);
        pseudo = sumar(trama.get(mac + 12..mac + 20)?, 6);
    }
    trama.get_mut(desde + 16..desde + 18)?.copy_from_slice(&(pseudo as u16).to_be_bytes());
    Some(Cabeceras { mac, ip, tcp, ipv6 })
}
