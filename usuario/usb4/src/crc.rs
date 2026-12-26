//! Las dos sumas del protocolo: CRC-32C para las tramas de control y la DROM,
//! y CRC-8 para el identificador que trae la DROM.

const fn tabla() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut b = 0;
        while b < 8 {
            // Polinomio de Castagnoli, con los bits al revés.
            c = if c & 1 != 0 { c >> 1 ^ 0x82F6_3B78 } else { c >> 1 };
            b += 1;
        }
        t[n] = c;
        n += 1;
    }
    t
}

static TABLA: [u32; 256] = tabla();

pub fn crc32c(datos: &[u8]) -> u32 {
    let mut c = u32::MAX;
    for &b in datos {
        c = c >> 8 ^ TABLA[((c ^ u32::from(b)) & 0xFF) as usize];
    }
    !c
}

/// CRC-8 de polinomio 7 y comienzo 0xFF.
pub fn crc8(datos: &[u8]) -> u8 {
    let mut c = 0xFFu8;
    for &b in datos {
        c ^= b;
        for _ in 0..8 {
            c = if c & 0x80 != 0 { c << 1 ^ 7 } else { c << 1 };
        }
    }
    c
}
