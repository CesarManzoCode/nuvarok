//! SBC, el códec obligatorio de A2DP (A2DP 1.4, apéndice B), y mSBC, el de voz
//! de banda ancha de HFP. En enteros: el espacio de usuario no usa la FPU.
//!
//! Las muestras de subbanda van en Q12; las PCM son de 16 bits.

use alloc::vec::Vec;

use super::bits::{EscritorBits, LectorBits};
use super::sbc_tablas::{ANALISIS4, ANALISIS8, PROTO4, PROTO8, SINTESIS4, SINTESIS8};

const SINCRONIA: u8 = 0x9c;
const SINCRONIA_MSBC: u8 = 0xad;
const MAX_BLOQUES: usize = 16;
const MAX_SUB: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modo {
    Mono = 0,
    Dual = 1,
    Estereo = 2,
    Conjunto = 3,
}

impl Modo {
    pub fn canales(self) -> usize {
        if self == Modo::Mono { 1 } else { 2 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parametros {
    /// 16000, 32000, 44100 o 48000.
    pub frecuencia: u32,
    /// 4, 8, 12 o 16 (15 en mSBC).
    pub bloques: usize,
    pub modo: Modo,
    /// Asignación SNR; si no, por sonoridad.
    pub snr: bool,
    /// 4 u 8.
    pub subbandas: usize,
    pub bitpool: u8,
    pub msbc: bool,
}

/// Los de mSBC (HFP).
pub const MSBC: Parametros =
    Parametros { frecuencia: 16000, bloques: 15, modo: Modo::Mono, snr: false, subbandas: 8, bitpool: 26, msbc: true };

impl Parametros {
    fn indice_frecuencia(&self) -> usize {
        match self.frecuencia {
            16000 => 0,
            32000 => 1,
            44100 => 2,
            _ => 3,
        }
    }

    pub fn canales(&self) -> usize {
        self.modo.canales()
    }

    /// Muestras por canal de una trama.
    pub fn muestras(&self) -> usize {
        self.bloques * self.subbandas
    }

    /// Bytes de una trama codificada (B.9).
    pub fn bytes_trama(&self) -> usize {
        let base = 4 + 4 * self.subbandas * self.canales() / 8;
        let pool = usize::from(self.bitpool);
        let bits = match self.modo {
            Modo::Mono | Modo::Dual => self.bloques * self.canales() * pool,
            Modo::Estereo => self.bloques * pool,
            Modo::Conjunto => self.subbandas + self.bloques * pool,
        };
        base + bits.div_ceil(8)
    }

    fn valido(&self) -> bool {
        let tope = match self.modo {
            Modo::Mono | Modo::Dual => 16 * self.subbandas,
            _ => 32 * self.subbandas,
        };
        matches!(self.subbandas, 4 | 8) && (4..=MAX_BLOQUES).contains(&self.bloques) && usize::from(self.bitpool) <= tope.min(250)
    }
}

/// CRC-8 de la trama (x⁸+x⁴+x³+x²+1, empieza en 0x0F), bit a bit.
struct Crc(u8);

impl Crc {
    fn bits(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            let entra = (v >> i & 1) as u8;
            let sale = self.0 >> 7;
            self.0 <<= 1;
            if sale != entra {
                self.0 ^= 0x1d;
            }
        }
    }
}

type Factores = [[u8; MAX_SUB]; 2];
type Muestras = [[[i32; MAX_SUB]; 2]; MAX_BLOQUES];

/// Cuántos bits le toca a cada subbanda (B.6.3).
fn asignar(p: &Parametros, sf: &Factores) -> [[u8; MAX_SUB]; 2] {
    const OFFSET4: [[i32; 4]; 4] = [[-1, 0, 0, 0], [-2, 0, 0, 1], [-2, 0, 0, 1], [-2, 0, 0, 1]];
    const OFFSET8: [[i32; 8]; 4] = [
        [-2, 0, 0, 0, 0, 0, 0, 1],
        [-3, 0, 0, 0, 0, 0, 1, 2],
        [-4, 0, 0, 0, 0, 0, 1, 2],
        [-4, 0, 0, 0, 0, 0, 1, 2],
    ];
    let nsb = p.subbandas;
    let f = p.indice_frecuencia();
    let mut necesidad = [[0i32; MAX_SUB]; 2];
    for ch in 0..p.canales() {
        for sb in 0..nsb {
            let s = i32::from(sf[ch][sb]);
            necesidad[ch][sb] = if p.snr {
                s
            } else if s == 0 {
                -5
            } else {
                let desfase = if nsb == 4 { OFFSET4[f][sb.min(3)] } else { OFFSET8[f][sb] };
                let sonoridad = s - desfase;
                if sonoridad > 0 { sonoridad / 2 } else { sonoridad }
            };
        }
    }
    let mut bits = [[0u8; MAX_SUB]; 2];
    let pool = i32::from(p.bitpool);
    // Mono y dual reparten por canal; los estéreo, los dos a la vez.
    let grupos: &[&[usize]] = match p.modo {
        Modo::Mono => &[&[0]],
        Modo::Dual => &[&[0], &[1]],
        Modo::Estereo | Modo::Conjunto => &[&[0, 1]],
    };
    for &canales in grupos {
        let maximo = canales.iter().flat_map(|&c| necesidad[c][..nsb].iter()).copied().fold(0, i32::max);
        let (mut cuenta, mut rebanada, mut corte) = (0i32, 0i32, maximo + 1);
        loop {
            corte -= 1;
            cuenta += rebanada;
            rebanada = 0;
            for &ch in canales {
                for &n in &necesidad[ch][..nsb] {
                    if n > corte + 1 && n < corte + 16 {
                        rebanada += 1;
                    } else if n == corte + 1 {
                        rebanada += 2;
                    }
                }
            }
            // Con bitpool 0 o muy chico el corte bajaría sin fin.
            if cuenta + rebanada >= pool || corte < -32 {
                break;
            }
        }
        if cuenta + rebanada == pool {
            cuenta += rebanada;
            corte -= 1;
        }
        for &ch in canales {
            for sb in 0..nsb {
                let n = necesidad[ch][sb];
                bits[ch][sb] = if n < corte + 2 { 0 } else { (n - corte).min(16) as u8 };
            }
        }
        // Lo que sobra, de la primera subbanda hacia arriba, alternando canales.
        for sb in 0..nsb {
            for &ch in canales {
                if cuenta >= pool {
                    break;
                }
                let b = bits[ch][sb];
                if (2..16).contains(&b) {
                    bits[ch][sb] = b + 1;
                    cuenta += 1;
                } else if necesidad[ch][sb] == corte + 1 && pool > cuenta + 1 {
                    bits[ch][sb] = 2;
                    cuenta += 2;
                }
            }
        }
        for sb in 0..nsb {
            for &ch in canales {
                if cuenta >= pool {
                    break;
                }
                if bits[ch][sb] < 16 {
                    bits[ch][sb] += 1;
                    cuenta += 1;
                }
            }
        }
    }
    bits
}

/// El banco de análisis de un canal (B.7.1).
#[derive(Clone)]
struct Analisis {
    x: [i32; 80],
}

impl Analisis {
    fn bloque(&mut self, sub: usize, entrada: &[i32], salida: &mut [i32; MAX_SUB]) {
        let (proto, cosenos): (&[i32], &[i32]) = if sub == 4 { (&PROTO4, &ANALISIS4) } else { (&PROTO8, &ANALISIS8) };
        let largo = 10 * sub;
        self.x.copy_within(0..largo - sub, sub);
        for (i, &m) in entrada.iter().take(sub).enumerate() {
            self.x[sub - 1 - i] = m;
        }
        let mut y = [0i32; 2 * MAX_SUB];
        for (i, y) in y.iter_mut().take(2 * sub).enumerate() {
            let suma: i64 = (0..5).map(|k| i64::from(proto[i + k * 2 * sub]) * i64::from(self.x[i + k * 2 * sub])).sum();
            // Q30 a Q15.
            *y = (suma >> 15) as i32;
        }
        for (i, s) in salida.iter_mut().take(sub).enumerate() {
            let suma: i64 = (0..2 * sub).map(|k| i64::from(cosenos[i * 2 * sub + k]) * i64::from(y[k])).sum();
            // Q30 a Q12.
            *s = (suma >> 18) as i32;
        }
    }
}

/// El banco de síntesis de un canal (B.6.6).
#[derive(Clone)]
struct Sintesis {
    /// Q8.
    v: [i64; 160],
}

impl Sintesis {
    fn bloque(&mut self, sub: usize, entrada: &[i32; MAX_SUB], salida: &mut [i16; MAX_SUB]) {
        let (proto, cosenos): (&[i32], &[i32]) = if sub == 4 { (&PROTO4, &SINTESIS4) } else { (&PROTO8, &SINTESIS8) };
        self.v.copy_within(0..18 * sub, 2 * sub);
        for k in 0..2 * sub {
            let suma: i64 = (0..sub).map(|i| i64::from(cosenos[k * sub + i]) * i64::from(entrada[i])).sum();
            // Q27 a Q8.
            self.v[k] = suma >> 19;
        }
        // La ventana es el prototipo por -M.
        let ganancia = -(sub as i64);
        for (j, s) in salida.iter_mut().take(sub).enumerate() {
            let mut suma = 0i64;
            for i in 0..5 {
                let n = i * 2 * sub + j;
                suma = suma.saturating_add(self.v[i * 4 * sub + j].saturating_mul(i64::from(proto[n])));
                suma = suma.saturating_add(self.v[i * 4 * sub + 3 * sub + j].saturating_mul(i64::from(proto[n + sub])));
            }
            // Q38 a entero.
            let m = suma.saturating_mul(ganancia).saturating_add(1 << 37) >> 38;
            *s = m.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
        }
    }
}

/// El menor factor con `|máximo| < 2^(sf+1)`.
fn factor(maximo: u32) -> u8 {
    (0..15).find(|sf| maximo < (2u32 << sf) << 12).unwrap_or(15)
}

pub struct Codificador {
    p: Parametros,
    canales: [Analisis; 2],
}

impl Codificador {
    pub fn nuevo(p: Parametros) -> Option<Codificador> {
        p.valido().then(|| Codificador { p, canales: [Analisis { x: [0; 80] }, Analisis { x: [0; 80] }] })
    }

    pub fn parametros(&self) -> &Parametros {
        &self.p
    }

    /// Cambia el bitpool (calidad) entre tramas.
    pub fn fijar_bitpool(&mut self, bitpool: u8) {
        let p = Parametros { bitpool, ..self.p };
        if p.valido() {
            self.p = p;
        }
    }

    /// Codifica una trama a partir de `muestras()` cuadros intercalados; lo que
    /// falte va en silencio. Agrega la trama a `salida`.
    pub fn codificar(&mut self, pcm: &[i16], salida: &mut Vec<u8>) {
        let p = self.p;
        let (nsb, canales) = (p.subbandas, p.canales());
        let mut sub: Muestras = [[[0; MAX_SUB]; 2]; MAX_BLOQUES];
        for (blk, b) in sub.iter_mut().take(p.bloques).enumerate() {
            for ch in 0..canales {
                let mut entrada = [0i32; MAX_SUB];
                for (i, e) in entrada.iter_mut().take(nsb).enumerate() {
                    *e = i32::from(pcm.get((blk * nsb + i) * canales + ch).copied().unwrap_or(0));
                }
                self.canales[ch].bloque(nsb, &entrada, &mut b[ch]);
            }
        }
        let maximo = |s: &Muestras, ch: usize, sb: usize| s[..p.bloques].iter().map(|b| b[ch][sb].unsigned_abs()).max().unwrap_or(0);
        let mut sf: Factores = [[0; MAX_SUB]; 2];
        for ch in 0..canales {
            for sb in 0..nsb {
                sf[ch][sb] = factor(maximo(&sub, ch, sb));
            }
        }
        let mut union = 0u32;
        if p.modo == Modo::Conjunto {
            for sb in 0..nsb - 1 {
                let suma = |b: &[[i32; MAX_SUB]; 2]| (b[0][sb] + b[1][sb]) >> 1;
                let resta = |b: &[[i32; MAX_SUB]; 2]| (b[0][sb] - b[1][sb]) >> 1;
                let m = factor(sub[..p.bloques].iter().map(|b| suma(b).unsigned_abs()).max().unwrap_or(0));
                let s = factor(sub[..p.bloques].iter().map(|b| resta(b).unsigned_abs()).max().unwrap_or(0));
                if u32::from(sf[0][sb]) + u32::from(sf[1][sb]) > u32::from(m) + u32::from(s) {
                    for b in sub.iter_mut().take(p.bloques) {
                        (b[0][sb], b[1][sb]) = (suma(b), resta(b));
                    }
                    (sf[0][sb], sf[1][sb]) = (m, s);
                    union |= 1 << (nsb - 1 - sb);
                }
            }
        }
        let cabecera = if p.msbc {
            [SINCRONIA_MSBC, 0, 0]
        } else {
            let campos = (p.indice_frecuencia() as u8) << 6
                | ((p.bloques / 4 - 1) as u8) << 4
                | (p.modo as u8) << 2
                | u8::from(p.snr) << 1
                | u8::from(nsb == 8);
            [SINCRONIA, campos, p.bitpool]
        };
        let mut crc = Crc(0x0f);
        crc.bits(u32::from(cabecera[1]), 8);
        crc.bits(u32::from(cabecera[2]), 8);
        if p.modo == Modo::Conjunto {
            crc.bits(union, nsb as u32);
        }
        for ch in 0..canales {
            for &f in &sf[ch][..nsb] {
                crc.bits(u32::from(f), 4);
            }
        }
        let mut e = EscritorBits::default();
        for b in cabecera {
            e.poner(u32::from(b), 8);
        }
        e.poner(u32::from(crc.0), 8);
        if p.modo == Modo::Conjunto {
            e.poner(union, nsb as u32);
        }
        for ch in 0..canales {
            for &f in &sf[ch][..nsb] {
                e.poner(u32::from(f), 4);
            }
        }
        let bits = asignar(&p, &sf);
        for b in sub.iter().take(p.bloques) {
            for ch in 0..canales {
                for sb in 0..nsb {
                    let n = bits[ch][sb];
                    if n == 0 {
                        continue;
                    }
                    let niveles = (1i64 << n) - 1;
                    let escala = (2i64 << sf[ch][sb]) << 12;
                    let q = (i64::from(b[ch][sb]) + escala).clamp(0, 2 * escala) * niveles / (2 * escala);
                    e.poner(q.clamp(0, niveles) as u32, u32::from(n));
                }
            }
        }
        e.datos.resize(p.bytes_trama(), 0);
        salida.extend_from_slice(&e.datos);
    }
}

pub struct Decodificador {
    canales: [Sintesis; 2],
    /// Solo acepta tramas mSBC.
    msbc: bool,
}

impl Decodificador {
    pub fn nuevo(msbc: bool) -> Decodificador {
        Decodificador { canales: [Sintesis { v: [0; 160] }, Sintesis { v: [0; 160] }], msbc }
    }

    /// Los parámetros de la trama que empieza en `datos`.
    pub fn cabecera(&self, datos: &[u8]) -> Result<Parametros, &'static str> {
        let &[sincronia, campos, pool, ..] = datos else { return Err("trama SBC cortada") };
        if self.msbc {
            return if sincronia == SINCRONIA_MSBC { Ok(MSBC) } else { Err("trama mSBC sin sincronía") };
        }
        if sincronia != SINCRONIA {
            return Err("trama SBC sin sincronía");
        }
        let p = Parametros {
            frecuencia: [16000, 32000, 44100, 48000][usize::from(campos >> 6)],
            bloques: 4 * (usize::from(campos >> 4 & 3) + 1),
            modo: [Modo::Mono, Modo::Dual, Modo::Estereo, Modo::Conjunto][usize::from(campos >> 2 & 3)],
            snr: campos & 2 != 0,
            subbandas: if campos & 1 != 0 { 8 } else { 4 },
            bitpool: pool,
            msbc: false,
        };
        if p.valido() { Ok(p) } else { Err("trama SBC con parámetros imposibles") }
    }

    /// Decodifica una trama: agrega a `salida` las muestras intercaladas y
    /// devuelve los bytes que ocupaba.
    pub fn decodificar(&mut self, datos: &[u8], salida: &mut Vec<i16>) -> Result<(usize, Parametros), &'static str> {
        let p = self.cabecera(datos)?;
        let (nsb, canales) = (p.subbandas, p.canales());
        let largo = p.bytes_trama();
        let trama = datos.get(..largo).ok_or("trama SBC cortada")?;
        let corta = "trama SBC cortada";
        let mut l = LectorBits::nuevo(trama);
        l.leer(8).ok_or(corta)?;
        let mut crc = Crc(0x0f);
        crc.bits(l.leer(8).ok_or(corta)?, 8);
        crc.bits(l.leer(8).ok_or(corta)?, 8);
        let esperado = l.leer(8).ok_or(corta)?;
        let mut union = 0;
        if p.modo == Modo::Conjunto {
            union = l.leer(nsb as u32).ok_or(corta)?;
            crc.bits(union, nsb as u32);
        }
        let mut sf: Factores = [[0; MAX_SUB]; 2];
        for ch in 0..canales {
            for f in sf[ch].iter_mut().take(nsb) {
                let v = l.leer(4).ok_or(corta)?;
                crc.bits(v, 4);
                *f = v as u8;
            }
        }
        if u32::from(crc.0) != esperado {
            return Err("trama SBC con CRC malo");
        }
        let bits = asignar(&p, &sf);
        for _ in 0..p.bloques {
            let mut sub = [[0i32; MAX_SUB]; 2];
            for ch in 0..canales {
                for sb in 0..nsb {
                    let n = bits[ch][sb];
                    if n == 0 {
                        continue;
                    }
                    let niveles = (1i64 << n) - 1;
                    let escala = (2i64 << sf[ch][sb]) << 12;
                    let a = i64::from(l.leer(u32::from(n)).ok_or(corta)?);
                    sub[ch][sb] = ((2 * a + 1 - niveles) * escala / niveles) as i32;
                }
            }
            if p.modo == Modo::Conjunto {
                for sb in 0..nsb {
                    if union >> (nsb - 1 - sb) & 1 != 0 {
                        let (m, s) = (sub[0][sb], sub[1][sb]);
                        (sub[0][sb], sub[1][sb]) = (m.saturating_add(s), m.saturating_sub(s));
                    }
                }
            }
            let mut pcm = [[0i16; MAX_SUB]; 2];
            for ch in 0..canales {
                self.canales[ch].bloque(nsb, &sub[ch], &mut pcm[ch]);
            }
            for i in 0..nsb {
                for canal in pcm.iter().take(canales) {
                    salida.push(canal[i]);
                }
            }
        }
        Ok((largo, p))
    }
}
