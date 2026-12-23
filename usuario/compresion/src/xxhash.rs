//! xxHash64, de una vez y por partes, escrito a partir de su especificación
//! pública (I-034). Lo usan las sumas de Btrfs y los marcos de zstd.

const P1: u64 = 0x9E37_79B1_85EB_CA87;
const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const P3: u64 = 0x1656_67B1_9E37_79F9;
const P4: u64 = 0x85EB_CA77_C2B2_AE63;
const P5: u64 = 0x27D4_EB2F_1656_67C5;

fn ronda(acc: u64, entrada: u64) -> u64 {
    acc.wrapping_add(entrada.wrapping_mul(P2)).rotate_left(31).wrapping_mul(P1)
}

fn mezclar(acc: u64, v: u64) -> u64 {
    (acc ^ ronda(0, v)).wrapping_mul(P1).wrapping_add(P4)
}

fn leer64(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}

fn leer32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// xxHash64 de `datos` con `semilla`.
pub fn xxhash64(datos: &[u8], semilla: u64) -> u64 {
    let largo = datos.len();
    let mut o = 0usize;
    let mut h: u64;
    if largo >= 32 {
        let mut v1 = semilla.wrapping_add(P1).wrapping_add(P2);
        let mut v2 = semilla.wrapping_add(P2);
        let mut v3 = semilla;
        let mut v4 = semilla.wrapping_sub(P1);
        while o + 32 <= largo {
            v1 = ronda(v1, leer64(datos, o));
            v2 = ronda(v2, leer64(datos, o + 8));
            v3 = ronda(v3, leer64(datos, o + 16));
            v4 = ronda(v4, leer64(datos, o + 24));
            o += 32;
        }
        h = v1
            .rotate_left(1)
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));
        h = mezclar(h, v1);
        h = mezclar(h, v2);
        h = mezclar(h, v3);
        h = mezclar(h, v4);
    } else {
        h = semilla.wrapping_add(P5);
    }
    h = h.wrapping_add(largo as u64);
    while o + 8 <= largo {
        h ^= ronda(0, leer64(datos, o));
        h = h.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
        o += 8;
    }
    if o + 4 <= largo {
        h ^= (leer32(datos, o) as u64).wrapping_mul(P1);
        h = h.rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
        o += 4;
    }
    while o < largo {
        h ^= (datos[o] as u64).wrapping_mul(P5);
        h = h.rotate_left(11).wrapping_mul(P1);
        o += 1;
    }
    h ^= h >> 33;
    h = h.wrapping_mul(P2);
    h ^= h >> 29;
    h = h.wrapping_mul(P3);
    h ^= h >> 32;
    h
}

/// xxHash64 por partes (para sumas de contenido grandes que llegan en trozos).
pub struct Xxhash64 {
    v: [u64; 4],
    semilla: u64,
    total: u64,
    resto: [u8; 32],
    largo_resto: usize,
}

impl Xxhash64 {
    pub fn nuevo(semilla: u64) -> Xxhash64 {
        Xxhash64 {
            v: [
                semilla.wrapping_add(P1).wrapping_add(P2),
                semilla.wrapping_add(P2),
                semilla,
                semilla.wrapping_sub(P1),
            ],
            semilla,
            total: 0,
            resto: [0; 32],
            largo_resto: 0,
        }
    }

    fn bloque(&mut self, b: &[u8]) {
        for i in 0..4 {
            self.v[i] = ronda(self.v[i], leer64(b, i * 8));
        }
    }

    pub fn agregar(&mut self, mut datos: &[u8]) {
        self.total += datos.len() as u64;
        if self.largo_resto > 0 {
            let falta = 32 - self.largo_resto;
            let n = falta.min(datos.len());
            self.resto[self.largo_resto..self.largo_resto + n].copy_from_slice(&datos[..n]);
            self.largo_resto += n;
            datos = &datos[n..];
            if self.largo_resto == 32 {
                let r = self.resto;
                self.bloque(&r);
                self.largo_resto = 0;
            }
        }
        while datos.len() >= 32 {
            self.bloque(&datos[..32]);
            datos = &datos[32..];
        }
        self.resto[..datos.len()].copy_from_slice(datos);
        self.largo_resto = datos.len();
    }

    pub fn terminar(&self) -> u64 {
        let mut h = if self.total >= 32 {
            let [v1, v2, v3, v4] = self.v;
            let mut h = v1
                .rotate_left(1)
                .wrapping_add(v2.rotate_left(7))
                .wrapping_add(v3.rotate_left(12))
                .wrapping_add(v4.rotate_left(18));
            h = mezclar(h, v1);
            h = mezclar(h, v2);
            h = mezclar(h, v3);
            mezclar(h, v4)
        } else {
            self.semilla.wrapping_add(P5)
        };
        h = h.wrapping_add(self.total);
        let datos = &self.resto[..self.largo_resto];
        let mut o = 0;
        while o + 8 <= datos.len() {
            h ^= ronda(0, leer64(datos, o));
            h = h.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
            o += 8;
        }
        if o + 4 <= datos.len() {
            h ^= (leer32(datos, o) as u64).wrapping_mul(P1);
            h = h.rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
            o += 4;
        }
        while o < datos.len() {
            h ^= (datos[o] as u64).wrapping_mul(P5);
            h = h.rotate_left(11).wrapping_mul(P1);
            o += 1;
        }
        h ^= h >> 33;
        h = h.wrapping_mul(P2);
        h ^= h >> 29;
        h = h.wrapping_mul(P3);
        h ^= h >> 32;
        h
    }
}
