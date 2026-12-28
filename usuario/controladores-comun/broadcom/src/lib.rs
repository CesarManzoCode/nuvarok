//! Lo que comparten los controladores de Ethernet Broadcom: nada de registros
//! de un chip, solo lo que todos hacen igual con una trama o una dirección.

#![no_std]

extern crate alloc;

use controlador::familias::red::SumaEnvio;

/// `true` si sirve como dirección propia: ni de grupo ni ceros.
pub fn mac_valida(mac: &[u8; 6]) -> bool {
    mac[0] & 1 == 0 && *mac != [0; 6]
}

/// Una dirección local al azar, para un chip sin una válida.
pub fn mac_al_azar() -> [u8; 6] {
    let mut mac = [0u8; 6];
    if biblioteca::llamada::azar_obtener(&mut mac).is_err() {
        let t = biblioteca::tiempo::monotonico() as u64;
        mac.copy_from_slice(&t.to_le_bytes()[..6]);
    }
    mac[0] = (mac[0] & 0xfe) | 0x02;
    mac
}

/// La MAC en los seis bytes de `alto` (16 bits) y `bajo` (32), como la guardan
/// los registros de Broadcom.
pub fn mac_de_registros(alto: u32, bajo: u32) -> [u8; 6] {
    let (a, b) = (alto.to_be_bytes(), bajo.to_be_bytes());
    [a[2], a[3], b[0], b[1], b[2], b[3]]
}

pub fn mac_a_registros(m: &[u8; 6]) -> (u32, u32) {
    (u32::from(m[0]) << 8 | u32::from(m[1]), u32::from_be_bytes([m[2], m[3], m[4], m[5]]))
}

pub fn texto_mac(m: &[u8; 6]) -> alloc::string::String {
    alloc::format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

/// CRC-32 de Ethernet (reflejado), sin la inversión final: lo que usan los
/// filtros de multidifusión.
pub fn crc32(datos: &[u8]) -> u32 {
    let mut c = u32::MAX;
    for &b in datos {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 };
        }
    }
    c
}

/// Las cabeceras de una trama TCP que hay que partir, sin la etiqueta de VLAN.
#[derive(Clone, Copy, Debug)]
pub struct Tcp {
    pub ipv6: bool,
    /// Bytes de la cabecera IP, con sus opciones o extensiones.
    pub ip: usize,
    /// Bytes de la cabecera TCP, con sus opciones.
    pub tcp: usize,
}

impl Tcp {
    pub const ETHERNET: usize = 14;

    /// `None` si `datos` no es una trama Ethernet con IPv4 o IPv6 y TCP, con
    /// sus cabeceras enteras y algo detrás. `suma` dice dónde empieza TCP.
    pub fn leer(datos: &[u8], suma: &SumaEnvio) -> Option<Tcp> {
        let inicio = usize::from(suma.desde);
        let ip = inicio.checked_sub(Self::ETHERNET)?;
        if ip < if suma.ipv6 { 40 } else { 20 } {
            return None;
        }
        let tcp = usize::from(datos.get(inicio + 12)? >> 4) * 4;
        if tcp < 20 || inicio + tcp >= datos.len() {
            return None;
        }
        Some(Tcp { ipv6: suma.ipv6, ip, tcp })
    }

    /// Cabeceras IP y TCP juntas.
    pub fn cabeceras(&self) -> usize {
        self.ip + self.tcp
    }

    /// Deja la trama como la piden los chips que arman cada segmento: el largo
    /// IP de un segmento de `mss` bytes (IPv4), su suma en cero y la de TCP
    /// como diga `tcp_suma`.
    pub fn preparar(&self, trama: &mut [u8], mss: u16, tcp_suma: u16) {
        let largo = (self.cabeceras() as u16).saturating_add(mss);
        if !self.ipv6 {
            poner16(trama, Self::ETHERNET + 2, largo);
            poner16(trama, Self::ETHERNET + 10, 0);
        }
        poner16(trama, Self::ETHERNET + self.ip + 16, tcp_suma);
    }
}

fn poner16(trama: &mut [u8], en: usize, valor: u16) {
    if let Some(d) = trama.get_mut(en..en + 2) {
        d.copy_from_slice(&valor.to_be_bytes());
    }
}
