//! `struct snd_pcm_hw_params`: el refinado. El programa manda intervalos y
//! máscaras de lo que aceptaría y se le devuelven recortados a lo posible.

use crate::errno::{Errno, Res};

/// La estructura en palabras de 32 bits (608 bytes).
pub type Crudo = [u32; 152];

pub const ACCESO_MAPEADO: u32 = 0;
pub const ACCESO_ESCRITURA: u32 = 3;

/// Los formatos de muestra que se admiten y sus bits en memoria y útiles.
#[rustfmt::skip]
const FORMATOS: [(u32, u64, u32); 6] = [
    (1, 8, 8),    // U8
    (2, 16, 16),  // S16_LE
    (6, 32, 24),  // S24_LE
    (10, 32, 32), // S32_LE
    (14, 32, 32), // FLOAT_LE
    (32, 24, 24), // S24_3LE
];

/// Los intervalos, en el orden de la estructura (parámetros 8 a 19).
const BITS_MUESTRA: usize = 0;
const BITS_CUADRO: usize = 1;
const CANALES: usize = 2;
const FRECUENCIA: usize = 3;
const TIEMPO_PERIODO: usize = 4;
const PERIODO: usize = 5;
const BYTES_PERIODO: usize = 6;
const PERIODOS: usize = 7;
const TIEMPO_BUFER: usize = 8;
const BUFER: usize = 9;
const BYTES_BUFER: usize = 10;
const INTERVALOS: usize = 12;

/// Lo que se acepta de cada intervalo, antes de cruzarlo con lo pedido.
#[rustfmt::skip]
const LIMITES: [(u64, u64); INTERVALOS] = [
    (8, 32), (8, 256), (1, 8), (4000, 192_000),
    (0, u32::MAX as u64), (64, 65_536), (64, 2 << 20), (2, 1024),
    (0, u32::MAX as u64), (4096, 262_144), (4096, 8 << 20), (0, u32::MAX as u64),
];

/// Lo que quedó elegido con `HW_PARAMS`.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub formato: u32,
    pub canales: u32,
    pub frecuencia: u32,
    pub periodo: u64,
    pub bufer: u64,
}

impl Config {
    pub fn bytes_muestra(&self) -> usize {
        FORMATOS.iter().find(|f| f.0 == self.formato).map_or(4, |f| (f.1 / 8) as usize)
    }

    pub fn bytes_cuadro(&self) -> usize {
        self.bytes_muestra() * self.canales as usize
    }
}

struct Espacio {
    acceso: u32,
    formatos: [u32; 2],
    subformato: u32,
    v: [(u64, u64); INTERVALOS],
}

fn cruzar(v: &mut (u64, u64), min: u64, max: u64) {
    v.0 = v.0.max(min);
    v.1 = v.1.min(max);
}

/// `c = a * b / divisor`, en los tres sentidos.
fn producto(v: &mut [(u64, u64); INTERVALOS], a: usize, b: usize, c: usize, divisor: u64) {
    let (x, y) = (v[a], v[b]);
    cruzar(&mut v[c], x.0.saturating_mul(y.0) / divisor, x.1.saturating_mul(y.1).div_ceil(divisor));
    let z = v[c];
    if y.1 != 0 {
        cruzar(&mut v[a], z.0.saturating_mul(divisor).div_ceil(y.1), z.1.saturating_mul(divisor) / y.0.max(1));
    }
    let x = v[a];
    if x.1 != 0 {
        cruzar(&mut v[b], z.0.saturating_mul(divisor).div_ceil(x.1), z.1.saturating_mul(divisor) / x.0.max(1));
    }
}

/// `tiempo` (µs) = `cuadros` * 10⁶ / frecuencia. Con un cuadro de holgura
/// hacia atrás: los tiempos llegan redondeados.
fn tiempo(v: &mut [(u64, u64); INTERVALOS], cuadros: usize, t: usize) {
    const M: u64 = 1_000_000;
    let (s, r) = (v[cuadros], v[FRECUENCIA]);
    if r.0 == 0 || r.1 == 0 {
        return;
    }
    cruzar(&mut v[t], s.0.saturating_mul(M) / r.1, s.1.saturating_mul(M).div_ceil(r.0));
    let d = v[t];
    cruzar(&mut v[cuadros], d.0.saturating_mul(r.0) / M, d.1.saturating_mul(r.1).div_ceil(M));
    let s = v[cuadros];
    if d.1 != 0 {
        cruzar(&mut v[FRECUENCIA], s.0.saturating_mul(M) / d.1, s.1.saturating_mul(M).div_ceil(d.0.max(1)));
    }
}

impl Espacio {
    fn leer(c: &Crudo) -> Espacio {
        let mut v = LIMITES;
        for (i, l) in v.iter_mut().enumerate() {
            let (min, max, banderas) = (u64::from(c[65 + i * 3]), u64::from(c[66 + i * 3]), c[67 + i * 3]);
            // Los extremos abiertos se cierran; en los tiempos da igual.
            cruzar(l, min + u64::from(banderas & 1), max.saturating_sub(u64::from(banderas >> 1 & 1)));
        }
        Espacio {
            acceso: c[1] & (1 << ACCESO_MAPEADO | 1 << ACCESO_ESCRITURA),
            formatos: [
                c[9] & FORMATOS.iter().filter(|f| f.0 < 32).fold(0, |m, f| m | 1 << f.0),
                c[10] & FORMATOS.iter().filter(|f| f.0 >= 32).fold(0, |m, f| m | 1 << (f.0 - 32)),
            ],
            subformato: c[17] & 1,
            v,
        }
    }

    fn admite(&self, formato: u32) -> bool {
        self.formatos[(formato / 32) as usize] & 1 << (formato % 32) != 0
    }

    fn quitar(&mut self, formato: u32) {
        self.formatos[(formato / 32) as usize] &= !(1 << (formato % 32));
    }

    fn refinar(&mut self) -> Res<()> {
        for _ in 0..32 {
            let antes = (self.v, self.formatos);
            let (mut min, mut max) = (u64::MAX, 0);
            for (f, bits, _) in FORMATOS {
                if !self.admite(f) {
                    continue;
                }
                if bits < self.v[BITS_MUESTRA].0 || bits > self.v[BITS_MUESTRA].1 {
                    self.quitar(f);
                } else {
                    (min, max) = (min.min(bits), max.max(bits));
                }
            }
            cruzar(&mut self.v[BITS_MUESTRA], min, max);
            let v = &mut self.v;
            producto(v, BITS_MUESTRA, CANALES, BITS_CUADRO, 1);
            producto(v, PERIODO, PERIODOS, BUFER, 1);
            producto(v, PERIODO, BITS_CUADRO, BYTES_PERIODO, 8);
            producto(v, BUFER, BITS_CUADRO, BYTES_BUFER, 8);
            tiempo(v, PERIODO, TIEMPO_PERIODO);
            tiempo(v, BUFER, TIEMPO_BUFER);
            let vacio = v[..INTERVALOS - 1].iter().any(|x| x.0 > x.1);
            if vacio || self.acceso == 0 || self.formatos == [0, 0] || self.subformato == 0 {
                return Err(Errno::EINVAL);
            }
            if (self.v, self.formatos) == antes {
                break;
            }
        }
        Ok(())
    }

    fn escribir(&self, c: &mut Crudo) {
        c[1..25].fill(0);
        c[1] = self.acceso;
        (c[9], c[10]) = (self.formatos[0], self.formatos[1]);
        c[17] = self.subformato;
        for (i, v) in self.v.iter().enumerate().take(INTERVALOS - 1) {
            let fijo = v.0 == v.1;
            c[65 + i * 3] = v.0.min(u64::from(u32::MAX)) as u32;
            c[66 + i * 3] = v.1.min(u64::from(u32::MAX)) as u32;
            // Entero salvo los tiempos, que pueden no serlo.
            c[67 + i * 3] = if (i == TIEMPO_PERIODO || i == TIEMPO_BUFER) && !fijo { 0 } else { 4 };
        }
        let marca = self.v[BITS_MUESTRA];
        // cmask: todo pudo cambiar. info: mapeable, entrelazado, por bloques y con pausa.
        c[129] = u32::MAX;
        c[130] = 1 | 2 | 0x100 | 0x1_0000 | 0x8_0000;
        c[131] = if marca.0 == marca.1 {
            FORMATOS.iter().find(|f| self.admite(f.0)).map_or(marca.0 as u32, |f| f.2)
        } else {
            0
        };
        let r = self.v[FRECUENCIA];
        (c[132], c[133]) = if r.0 == r.1 { (r.0 as u32, 1) } else { (0, 0) };
        (c[134], c[135]) = (0, 0);
    }
}

/// `HW_REFINE`.
pub fn refinar(c: &mut Crudo) -> Res<()> {
    let mut e = Espacio::leer(c);
    e.refinar()?;
    e.escribir(c);
    Ok(())
}

/// `HW_PARAMS`: refina y deja un solo valor de cada cosa.
pub fn elegir(c: &mut Crudo) -> Res<(Config, u32)> {
    let mut e = Espacio::leer(c);
    e.refinar()?;
    e.acceso &= e.acceso.wrapping_neg();
    let formato = FORMATOS.iter().map(|f| f.0).find(|f| e.admite(*f)).ok_or(Errno::EINVAL)?;
    e.formatos = [0, 0];
    e.formatos[(formato / 32) as usize] = 1 << (formato % 32);
    // Lo demás, de uno en uno y refinando: lo mínimo, salvo el búfer.
    for (i, el_mayor) in [(CANALES, false), (FRECUENCIA, false), (PERIODO, false), (BUFER, true)] {
        let v = if el_mayor { e.v[i].1 } else { e.v[i].0 };
        e.v[i] = (v, v);
        e.refinar()?;
    }
    for i in [PERIODOS, TIEMPO_PERIODO, BYTES_PERIODO, TIEMPO_BUFER, BYTES_BUFER] {
        e.v[i].1 = e.v[i].0;
    }
    let config = Config {
        formato,
        canales: e.v[CANALES].0 as u32,
        frecuencia: e.v[FRECUENCIA].0 as u32,
        periodo: e.v[PERIODO].0,
        bufer: e.v[BUFER].0,
    };
    e.escribir(c);
    Ok((config, e.acceso.trailing_zeros()))
}
