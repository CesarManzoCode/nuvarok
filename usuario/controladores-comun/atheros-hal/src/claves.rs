//! La caché de claves: 128 entradas de 8 palabras desde 0x8800. Una clave TKIP
//! ocupa además la entrada 64 posiciones más allá para sus claves MIC.

use crate::acceso::Regs;

const BASE: u32 = 0x8800;
pub const ENTRADAS: usize = 128;
const MIC: usize = 64;
/// Bit de `MAC1`: la entrada se busca por la dirección del que transmite.
const VALIDA: u32 = 0x8000;

/// Tipo de cifrado de una entrada (`KEYTABLE_TYPE`).
pub mod tipo {
    pub const WEP40: u32 = 0;
    pub const WEP104: u32 = 1;
    pub const TKIP: u32 = 4;
    pub const CCM: u32 = 6;
    pub const NINGUNO: u32 = 7;
}

fn entrada(n: usize) -> u32 {
    BASE + (n as u32) * 32
}

fn le32(b: &[u8], d: usize) -> u32 {
    let mut p = [0u8; 4];
    for (i, o) in p.iter_mut().enumerate() {
        *o = b.get(d + i).copied().unwrap_or(0);
    }
    u32::from_le_bytes(p)
}

fn le16(b: &[u8], d: usize) -> u32 {
    le32(b, d) & 0xffff
}

fn escribir_palabras(r: &mut Regs, n: usize, palabras: [u32; 6]) {
    for (i, p) in palabras.iter().enumerate() {
        r.escribir(entrada(n) + 4 * i as u32, *p);
    }
}

fn escribir_mac(r: &mut Regs, n: usize, mac: Option<[u8; 6]>) {
    let (mut bajo, mut alto, mut marca) = (0u32, 0u32, VALIDA);
    if let Some(m) = mac {
        if m[0] & 1 != 0 {
            marca = 0;
        }
        bajo = le32(&m, 0);
        alto = le16(&m, 4);
        bajo = bajo >> 1 | (alto & 1) << 31;
        alto >>= 1;
    }
    r.escribir(entrada(n) + 24, bajo);
    r.escribir(entrada(n) + 28, alto | marca);
}

/// Deja vacía la entrada `n` (y la de su MIC si era TKIP).
pub fn borrar(r: &mut Regs, n: usize) {
    if n >= ENTRADAS {
        return;
    }
    let era = r.leer(entrada(n) + 20) & 7;
    r.agrupar();
    escribir_palabras(r, n, [0, 0, 0, 0, 0, tipo::NINGUNO]);
    r.escribir(entrada(n) + 24, 0);
    r.escribir(entrada(n) + 28, 0);
    if era == tipo::TKIP && n + MIC < ENTRADAS {
        escribir_palabras(r, n + MIC, [0, 0, 0, 0, 0, tipo::NINGUNO]);
        r.escribir(entrada(n + MIC) + 24, 0);
        r.escribir(entrada(n + MIC) + 28, 0);
    }
    r.soltar();
}

/// Escribe una clave. En TKIP `mic_rx`/`mic_tx` son las de 8 bytes de cada
/// sentido visto desde este equipo; `mic_junta` es la disposición de ath9k (las
/// dos en la misma entrada) frente a la de ath5k (solo una).
#[allow(clippy::too_many_arguments)]
pub fn escribir(
    r: &mut Regs,
    n: usize,
    cifrado: u32,
    clave: &[u8],
    mac: Option<[u8; 6]>,
    mic_rx: &[u8],
    mic_tx: &[u8],
    mic_junta: bool,
) {
    if n >= ENTRADAS {
        return;
    }
    let k0 = le32(clave, 0);
    let k1 = le16(clave, 4);
    let k2 = le32(clave, 6);
    let k3 = le16(clave, 10);
    let mut k4 = le32(clave, 12);
    if clave.len() <= 13 {
        k4 &= 0xff;
    }
    r.agrupar();
    if cifrado == tipo::TKIP && n + MIC < ENTRADAS {
        // La clave va invertida hasta que las MIC están puestas, para que el chip
        // no use la entrada a medias.
        escribir_palabras(r, n, [!k0, !k1, k2, k3, k4, cifrado]);
        escribir_mac(r, n, mac);
        let m = if mic_junta {
            [le32(mic_rx, 0), le16(mic_tx, 2), le32(mic_rx, 4), le16(mic_tx, 0), le32(mic_tx, 4)]
        } else {
            [le32(mic_rx, 0), 0, le32(mic_rx, 4), 0, 0]
        };
        escribir_palabras(r, n + MIC, [m[0], m[1], m[2], m[3], m[4], tipo::NINGUNO]);
        r.escribir(entrada(n + MIC) + 24, 0);
        r.escribir(entrada(n + MIC) + 28, 0);
        r.escribir(entrada(n), k0);
        r.escribir(entrada(n) + 4, k1);
    } else {
        escribir_palabras(r, n, [k0, k1, k2, k3, k4, cifrado]);
        escribir_mac(r, n, mac);
    }
    r.soltar();
}

/// Reparto de las entradas: 0 a 3 para las claves de grupo y WEP por su índice,
/// el resto para las de pareja.
pub struct Cache {
    usada: [bool; ENTRADAS],
}

impl Default for Cache {
    fn default() -> Cache {
        Cache { usada: [false; ENTRADAS] }
    }
}

impl Cache {
    pub fn reservar(&mut self, tkip: bool) -> Option<usize> {
        let n = (4..MIC).find(|&n| !self.usada[n] && (!tkip || !self.usada[n + MIC]))?;
        self.usada[n] = true;
        if tkip {
            self.usada[n + MIC] = true;
        }
        Some(n)
    }

    /// Marca una entrada fija (las de grupo).
    pub fn ocupar(&mut self, n: usize) {
        if let Some(u) = self.usada.get_mut(n) {
            *u = true;
        }
    }

    pub fn liberar(&mut self, n: usize, tkip: bool) {
        if let Some(u) = self.usada.get_mut(n) {
            *u = false;
        }
        if tkip && let Some(u) = self.usada.get_mut(n + MIC) {
            *u = false;
        }
    }
}
