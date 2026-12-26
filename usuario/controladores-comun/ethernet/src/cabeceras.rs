//! Las cabeceras de una trama TCP o UDP que se va a enviar: los chips las piden
//! para partirla en segmentos o para sumarla.

use controlador::familias::red::{Envio, Filtro};

/// Dónde empieza cada cabecera, en bytes desde el comienzo de la trama.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cabeceras {
    /// Comienzo de IP (tras Ethernet y la etiqueta, si la trae).
    pub ip: usize,
    /// Comienzo de TCP o UDP.
    pub transporte: usize,
    /// Largo de todo lo anterior a los datos.
    pub total: usize,
    pub ipv6: bool,
    pub protocolo: u8,
}

fn be16(d: &[u8], en: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*d.get(en)?, *d.get(en + 1)?]))
}

impl Cabeceras {
    /// Lee Ethernet (con o sin 802.1Q), IPv4 o IPv6 sin extensiones, y TCP o
    /// UDP. `None` si es otra cosa o está cortada.
    pub fn de(trama: &[u8]) -> Option<Cabeceras> {
        let mut ip = 14;
        let mut tipo = be16(trama, 12)?;
        if tipo == 0x8100 {
            tipo = be16(trama, 16)?;
            ip = 18;
        }
        let (transporte, protocolo, ipv6) = match tipo {
            0x0800 => {
                let ihl = usize::from(*trama.get(ip)? & 0x0f) * 4;
                if ihl < 20 {
                    return None;
                }
                (ip + ihl, *trama.get(ip + 9)?, false)
            }
            0x86dd => (ip + 40, *trama.get(ip + 6)?, true),
            _ => return None,
        };
        let largo = match protocolo {
            6 => usize::from(*trama.get(transporte + 12)? >> 4) * 4,
            17 => 8,
            _ => return None,
        };
        let total = transporte + largo;
        (largo >= 8 && total <= trama.len()).then_some(Cabeceras { ip, transporte, total, ipv6, protocolo })
    }

    /// Deja la trama como la espera un chip que parte TCP: en la suma de TCP la
    /// de la seudocabecera sin el largo; en IPv4 la suma de IP en cero y en
    /// IPv6 el largo de la carga en cero. `false` si no es TCP.
    pub fn preparar_segmentacion(&self, trama: &mut [u8]) -> bool {
        if self.protocolo != 6 || self.total > trama.len() {
            return false;
        }
        let (desde, n) = if self.ipv6 { (self.ip + 8, 32) } else { (self.ip + 12, 8) };
        let mut suma = 6u32;
        for i in (0..n).step_by(2) {
            suma = suma.wrapping_add(u32::from(be16(trama, desde + i).unwrap_or(0)));
        }
        while suma >> 16 != 0 {
            suma = (suma & 0xffff) + (suma >> 16);
        }
        let en = self.transporte + 16;
        if let Some(c) = trama.get_mut(en..en + 2) {
            c.copy_from_slice(&(suma as u16).to_be_bytes());
        }
        // IPv4 pierde la suma (el largo se queda); IPv6, el largo de la carga.
        let en = self.ip + if self.ipv6 { 4 } else { 10 };
        if let Some(c) = trama.get_mut(en..en + 2) {
            c.fill(0);
        }
        true
    }
}

/// `true` si lo que pide el envío es coherente: los desplazamientos caen dentro
/// de la trama y la segmentación trae su suma.
pub fn envio_coherente(envio: &Envio<'_>) -> bool {
    let n = envio.datos.len();
    let suma = envio.suma.is_none_or(|s| {
        s.desde <= s.lugar && usize::from(s.desde) < n && usize::from(s.lugar) + 2 <= n
    });
    suma && envio.segmentar.is_none_or(|m| m != 0 && envio.suma.is_some())
}

/// Las direcciones que un filtro pide además de la propia: grupos y otras.
pub fn direcciones(filtro: &Filtro) -> impl Iterator<Item = &[u8; 6]> {
    filtro.grupos.iter().chain(filtro.direcciones.iter())
}
