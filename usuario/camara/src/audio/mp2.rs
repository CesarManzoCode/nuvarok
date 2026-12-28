//! Audio MPEG capa II (ISO/IEC 11172-3, y las frecuencias bajas de 13818-3), a
//! estéreo.

use alloc::vec::Vec;

use super::mp2_tablas::VENTANA;
use super::{Bits, coseno};

/// kbit/s por `bitrate_index` - 1: MPEG-1 y las frecuencias bajas.
const KBPS: [[u16; 14]; 2] = [
    [32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384],
    [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
];
const FRECUENCIAS: [u32; 3] = [44_100, 48_000, 32_000];

/// Niveles de cuantización; los de 3, 5 y 9 van de a tres en una palabra.
const NIVELES: [u32; 17] = [3, 5, 7, 9, 15, 31, 63, 127, 255, 511, 1023, 2047, 4095, 8191, 16383, 32767, 65535];
/// A qué cuantizador (más uno; 0: ninguno) lleva cada valor del reparto, por
/// tipo de subbanda (tablas 3-B.2).
const REPARTO: [[u8; 16]; 6] = [
    [0, 1, 2, 17, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 1, 2, 3, 4, 5, 6, 17, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 17],
    [0, 1, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17],
    [0, 1, 2, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 17],
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
];

/// Bits del reparto y tipo de cada subbanda: `(bits, tipo, cuántas)`.
type Tabla = &'static [(u32, usize, usize)];
const BAJA_C: Tabla = &[(4, 4, 2), (3, 4, 6)];
const BAJA_D: Tabla = &[(4, 4, 2), (3, 4, 10)];
const ALTA_A: Tabla = &[(4, 3, 3), (4, 2, 8), (3, 1, 12), (2, 0, 4)];
const ALTA_B: Tabla = &[(4, 3, 3), (4, 2, 8), (3, 1, 12), (2, 0, 7)];
const LSF: Tabla = &[(4, 5, 4), (3, 4, 7), (2, 4, 19)];

#[derive(Clone, Copy)]
pub struct Cabecera {
    pub largo: usize,
    pub frecuencia: u32,
    crc: bool,
    mono: bool,
    /// Desde qué subbanda los dos canales comparten las muestras.
    limite: usize,
    tabla: Tabla,
}

pub fn cabecera(d: &[u8]) -> Option<Cabecera> {
    let [0xff, b1, b2, b3, ..] = *d else { return None };
    // Versión MPEG-1 o 2, capa II.
    let baja = match b1 & 0xfe {
        0xfc => false,
        0xf4 => true,
        _ => return None,
    };
    let caudal = usize::from(b2 >> 4).checked_sub(1).filter(|&c| c < 14)?;
    let f = usize::from(b2 >> 2 & 3);
    let kbps = KBPS[usize::from(baja)][caudal];
    let frecuencia = *FRECUENCIAS.get(f)? >> u32::from(baja);
    let modo = b3 >> 6;
    let mono = modo == 3;
    let limite = match modo {
        1 => (usize::from(b3 >> 4 & 3) + 1) * 4,
        3 => 0,
        _ => 32,
    };
    let por_canal = if mono { kbps } else { kbps / 2 };
    let tabla = match por_canal {
        _ if baja => LSF,
        ..=48 if f == 2 => BAJA_D,
        ..=48 => BAJA_C,
        ..=80 => ALTA_A,
        _ if f == 1 => ALTA_A,
        _ => ALTA_B,
    };
    let largo = (144_000 * u32::from(kbps) / frecuencia + u32::from(b2 >> 1 & 1)) as usize;
    Some(Cabecera { largo, frecuencia, crc: b1 & 1 == 0, mono, limite, tabla })
}

pub struct Mp2 {
    /// La memoria del banco de síntesis de cada canal, circular.
    v: [[f32; 1024]; 2],
    pos: usize,
    giro: [[f32; 32]; 64],
}

impl Default for Mp2 {
    fn default() -> Mp2 {
        let mut giro = [[0.0; 32]; 64];
        for (i, fila) in giro.iter_mut().enumerate() {
            for (k, g) in fila.iter_mut().enumerate() {
                *g = coseno(((16 + i) * (2 * k + 1)) as f32 * (core::f32::consts::PI / 64.0));
            }
        }
        Mp2 { v: [[0.0; 1024]; 2], pos: 0, giro }
    }
}

impl Mp2 {
    /// Treinta y dos muestras de un canal desde sus subbandas.
    fn sintetizar(&mut self, canal: usize, s: &[f32; 32], sal: &mut [f32; 32]) {
        let v = &mut self.v[canal];
        for (i, fila) in self.giro.iter().enumerate() {
            v[(self.pos + i) % 1024] = fila.iter().zip(s).map(|(g, x)| g * x).sum();
        }
        *sal = [0.0; 32];
        for i in 0..8 {
            for j in 0..32 {
                let a = v[(self.pos + i * 128 + j) % 1024];
                let b = v[(self.pos + i * 128 + 96 + j) % 1024];
                sal[j] += (a * VENTANA[i * 64 + j] + b * VENTANA[i * 64 + 32 + j]) * (1.0 / 32768.0);
            }
        }
    }

    /// Decodifica una trama entera y añade sus 1152 cuadros estéreo.
    pub fn trama(&mut self, d: &[u8], salida: &mut Vec<i16>) -> Result<(), &'static str> {
        let c = cabecera(d).ok_or("no es una trama MPEG de capa II")?;
        let d = d.get(..c.largo).ok_or("una trama MPEG cortada")?;
        let mut b = Bits::nuevo(d);
        b.saltar(if c.crc { 48 } else { 32 });
        let canales = if c.mono { 1 } else { 2 };
        // La tabla, desplegada: bits y tipo de cada subbanda.
        let mut bandas = [(0, 0); 32];
        let mut total = 0;
        for &(bits, tipo, cuantas) in c.tabla {
            bandas[total..total + cuantas].fill((bits, tipo));
            total += cuantas;
        }
        let limite = if c.mono { 0 } else { c.limite.min(total) };
        let mut reparto = [[0u8; 32]; 2];
        for (sb, &(bits, tipo)) in bandas.iter().enumerate().take(total) {
            if sb < limite {
                for r in &mut reparto {
                    r[sb] = REPARTO[tipo][b.leer(bits) as usize];
                }
            } else {
                let q = REPARTO[tipo][b.leer(bits) as usize];
                (reparto[0][sb], reparto[1][sb]) = (q, q);
            }
        }
        // Qué factores de escala vienen, y los factores.
        let mut cuales = [[0u32; 32]; 2];
        for sb in 0..total {
            for ch in 0..canales {
                if reparto[ch][sb] != 0 {
                    cuales[ch][sb] = b.leer(2);
                }
            }
        }
        // 2^(1 - i/3); el 63 no existe.
        let factor = |i: u32| {
            if i == 63 {
                return 0.0;
            }
            [2.0, 1.587_401_1, 1.259_921][i as usize % 3] / (1u32 << (i / 3)) as f32
        };
        let mut escala = [[[0.0f32; 3]; 32]; 2];
        for sb in 0..total {
            for ch in 0..canales {
                if reparto[ch][sb] == 0 {
                    continue;
                }
                let e = &mut escala[ch][sb];
                let a = factor(b.leer(6));
                *e = match cuales[ch][sb] {
                    0 => [a, factor(b.leer(6)), factor(b.leer(6))],
                    1 => [a, a, factor(b.leer(6))],
                    2 => [a; 3],
                    _ => {
                        let z = factor(b.leer(6));
                        [a, z, z]
                    }
                };
            }
        }
        salida.reserve(1152 * 2);
        for parte in 0..3 {
            for _ in 0..4 {
                // Tres muestras de cada subbanda.
                let mut s = [[[0.0f32; 32]; 3]; 2];
                for sb in 0..total {
                    let propios = if sb < limite { canales } else { 1 };
                    for ch in 0..propios {
                        let q = usize::from(reparto[ch][sb]);
                        if q == 0 {
                            continue;
                        }
                        let n = NIVELES[q - 1];
                        let bits = u32::BITS - n.leading_zeros();
                        let codigos = match n {
                            3 | 5 | 9 => {
                                let v = b.leer(match n {
                                    3 => 5,
                                    5 => 7,
                                    _ => 10,
                                });
                                [v % n, v / n % n, (v / n / n).min(n - 1)]
                            }
                            _ => [b.leer(bits), b.leer(bits), b.leer(bits)],
                        };
                        // Con muestras compartidas, cada canal pone su factor.
                        let para = if sb < limite { ch..ch + 1 } else { 0..canales };
                        for c2 in para {
                            for (i, &codigo) in codigos.iter().enumerate() {
                                let x = (2 * codigo.min(n - 1)) as f32 - (n - 1) as f32;
                                s[c2][i][sb] = x / n as f32 * escala[c2][sb][parte];
                            }
                        }
                    }
                }
                for i in 0..3 {
                    self.pos = (self.pos + 1024 - 64) % 1024;
                    let mut pcm = [[0.0; 32]; 2];
                    for ch in 0..canales {
                        self.sintetizar(ch, &s[ch][i], &mut pcm[ch]);
                    }
                    if canales == 1 {
                        pcm[1] = pcm[0];
                    }
                    for n in 0..32 {
                        for canal in &pcm {
                            salida.push((canal[n] * 32767.0).clamp(-32768.0, 32767.0) as i16);
                        }
                    }
                }
            }
        }
        if b.agotado() {
            return Err("una trama MPEG más corta de lo que dice");
        }
        Ok(())
    }
}
