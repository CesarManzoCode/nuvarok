//! AC-3 (ATSC A/52), a estéreo. Las secciones citadas son las suyas. E-AC-3
//! (anexo E) no está.

use alloc::vec::Vec;

use super::ac3_tablas::{BAPTAB, BNDSZ, HTH, KBPS, LATAB, VENTANA};
use super::{Bits, coseno};

const NFCHANS: [usize; 8] = [2, 1, 2, 3, 3, 4, 4, 5];
// Tablas 7.6 a 7.11.
const SLOWDEC: [i32; 4] = [0x0f, 0x11, 0x13, 0x15];
const FASTDEC: [i32; 4] = [0x3f, 0x53, 0x67, 0x7b];
const SLOWGAIN: [i32; 4] = [0x540, 0x4d8, 0x478, 0x410];
const DBPBTAB: [i32; 4] = [0x000, 0x700, 0x900, 0xb00];
const FLOORTAB: [i32; 8] = [0x2f0, 0x2b0, 0x270, 0x230, 0x1f0, 0x170, 0x0f0, -0x800];
const FASTGAIN: [i32; 8] = [0x080, 0x100, 0x180, 0x200, 0x280, 0x300, 0x380, 0x400];

/// Cinco canales enteros, el de acoplamiento y el de graves.
const CANALES: usize = 7;
const CPL: usize = 5;
const LFE: usize = 6;
/// Coeficientes de un bloque.
const N: usize = 256;

const fn bandas() -> ([u8; 256], [u16; 51]) {
    let (mut de_bin, mut inicio) = ([49u8; 256], [0u16; 51]);
    let (mut banda, mut bin) = (0, 0);
    while banda < 50 {
        inicio[banda] = bin as u16;
        let mut k = 0;
        while k < BNDSZ[banda] {
            de_bin[bin] = banda as u8;
            bin += 1;
            k += 1;
        }
        banda += 1;
    }
    inicio[50] = bin as u16;
    (de_bin, inicio)
}

/// La banda de cada coeficiente (tabla 7.13) y dónde empieza cada banda.
const BANDAS: ([u8; 256], [u16; 51]) = bandas();

#[derive(Clone, Copy)]
struct Canal {
    exps: [u8; N],
    bap: [u8; N],
    mant: [f32; N],
    fin: usize,
    fsnr: i32,
    fgain: i32,
    /// Ajustes de la máscara (7.2.2.6): desplazamiento, largo y valor.
    dba: [(u8, u8, u8); 8],
    tramos: usize,
}

const CANAL: Canal = Canal { exps: [0; N], bap: [0; N], mant: [0.0; N], fin: 0, fsnr: 0, fgain: 0, dba: [(0, 0, 0); 8], tramos: 0 };

#[derive(Clone, Copy, Default)]
struct Parametros {
    sdecay: i32,
    fdecay: i32,
    sgain: i32,
    dbknee: i32,
    floor: i32,
    csnr: i32,
    fastleak: i32,
    slowleak: i32,
}

/// Lo que dura de un bloque a otro dentro de una trama.
struct Trama {
    ch: [Canal; CANALES],
    p: Parametros,
    ganancia: [f32; 2],
    cplinu: bool,
    chincpl: [bool; 5],
    phsflginu: bool,
    cplbegf: usize,
    cplstrt: usize,
    cplend: usize,
    /// La banda de acoplamiento de cada subbanda.
    banda_de: [usize; 18],
    ncplbnd: usize,
    cplco: [[f32; 18]; 5],
    fase: [bool; 18],
    rematflg: [bool; 4],
}

/// La transformada inversa (7.9.4), con sus giros ya calculados.
struct Imdct {
    giro1: [(f32, f32); 128],
    giro2: [(f32, f32); 64],
    raiz: [(f32, f32); 64],
}

impl Imdct {
    fn nueva() -> Imdct {
        const TAU: f32 = core::f32::consts::TAU;
        let par = |a: f32| (coseno(a), coseno(a - TAU / 4.0));
        let menos = |a: f32| {
            let (c, s) = par(a);
            (-c, -s)
        };
        let mut i = Imdct { giro1: [(0.0, 0.0); 128], giro2: [(0.0, 0.0); 64], raiz: [(0.0, 0.0); 64] };
        for (k, g) in i.giro1.iter_mut().enumerate() {
            *g = menos(TAU * (8 * k + 1) as f32 / 4096.0);
        }
        for (k, g) in i.giro2.iter_mut().enumerate() {
            *g = menos(TAU * (8 * k + 1) as f32 / 2048.0);
        }
        for (k, g) in i.raiz.iter_mut().enumerate() {
            *g = par(TAU * k as f32 / 128.0);
        }
        i
    }

    /// FFT inversa sin escalar, en el sitio; `z.len()` es 128 o 64.
    fn inversa(&self, z: &mut [(f32, f32)]) {
        let n = z.len();
        let bits = n.trailing_zeros();
        for i in 0..n {
            let j = i.reverse_bits() >> (usize::BITS - bits);
            if j > i {
                z.swap(i, j);
            }
        }
        let mut largo = 2;
        while largo <= n {
            let paso = 128 / largo;
            for inicio in (0..n).step_by(largo) {
                for k in 0..largo / 2 {
                    let (c, s) = self.raiz[k * paso];
                    let (a, b) = (z[inicio + k], z[inicio + k + largo / 2]);
                    let t = (b.0 * c - b.1 * s, b.0 * s + b.1 * c);
                    z[inicio + k] = (a.0 + t.0, a.1 + t.1);
                    z[inicio + k + largo / 2] = (a.0 - t.0, a.1 - t.1);
                }
            }
            largo *= 2;
        }
    }

    /// Giro, FFT y giro de `x`, con `giro.len()` puntos complejos.
    fn mitad(&self, x: &[f32], giro: &[(f32, f32)], y: &mut [(f32, f32)]) {
        let n = giro.len();
        for (k, (z, &(c, s))) in y.iter_mut().zip(giro).enumerate() {
            let (a, b) = (x[2 * n - 2 * k - 1], x[2 * k]);
            *z = (a * c - b * s, b * c + a * s);
        }
        self.inversa(&mut y[..n]);
        for (z, &(c, s)) in y.iter_mut().zip(giro) {
            *z = (z.0 * c - z.1 * s, z.1 * c + z.0 * s);
        }
    }

    /// De 256 coeficientes a 512 muestras enventanadas.
    fn bloque(&self, x: &[f32; N], cortos: bool, sal: &mut [f32; 2 * N]) {
        let w = &VENTANA;
        if !cortos {
            let mut y = [(0.0, 0.0); 128];
            self.mitad(x, &self.giro1, &mut y);
            for n in 0..64 {
                sal[2 * n] = -y[64 + n].1 * w[2 * n];
                sal[2 * n + 1] = y[63 - n].0 * w[2 * n + 1];
                sal[128 + 2 * n] = -y[n].0 * w[128 + 2 * n];
                sal[128 + 2 * n + 1] = y[127 - n].1 * w[128 + 2 * n + 1];
                sal[256 + 2 * n] = -y[64 + n].0 * w[255 - 2 * n];
                sal[256 + 2 * n + 1] = y[63 - n].1 * w[254 - 2 * n];
                sal[384 + 2 * n] = y[n].1 * w[127 - 2 * n];
                sal[384 + 2 * n + 1] = -y[127 - n].0 * w[126 - 2 * n];
            }
            return;
        }
        let (mut x1, mut x2) = ([0.0; 128], [0.0; 128]);
        for k in 0..128 {
            (x1[k], x2[k]) = (x[2 * k], x[2 * k + 1]);
        }
        let (mut y1, mut y2) = ([(0.0, 0.0); 64], [(0.0, 0.0); 64]);
        self.mitad(&x1, &self.giro2, &mut y1);
        self.mitad(&x2, &self.giro2, &mut y2);
        for n in 0..64 {
            sal[2 * n] = -y1[n].1 * w[2 * n];
            sal[2 * n + 1] = y1[63 - n].0 * w[2 * n + 1];
            sal[128 + 2 * n] = -y1[n].0 * w[128 + 2 * n];
            sal[128 + 2 * n + 1] = y1[63 - n].1 * w[128 + 2 * n + 1];
            sal[256 + 2 * n] = -y2[n].0 * w[255 - 2 * n];
            sal[256 + 2 * n + 1] = y2[63 - n].1 * w[254 - 2 * n];
            sal[384 + 2 * n] = y2[n].1 * w[127 - 2 * n];
            sal[384 + 2 * n + 1] = -y2[63 - n].0 * w[126 - 2 * n];
        }
    }
}

pub struct Ac3 {
    imdct: Imdct,
    /// La segunda mitad del bloque anterior de cada canal.
    retardo: [[f32; N]; 5],
    /// Registro del ruido que rellena lo que no lleva bits (7.3.4).
    azar: u16,
}

/// Lo que dice el principio de una trama: su largo en bytes y su frecuencia.
pub fn cabecera(d: &[u8]) -> Option<(usize, u32)> {
    let [0x0b, 0x77, _, _, c, bsi, ..] = *d else { return None };
    let (fscod, codigo) = (c >> 6, usize::from(c & 0x3f));
    // Con `bsid` mayor que 8 no es AC-3.
    if fscod == 3 || codigo >= 38 || bsi >> 3 > 8 {
        return None;
    }
    let kbps = usize::from(KBPS[codigo / 2]);
    let (palabras, frecuencia) = match fscod {
        0 => (kbps * 2, 48_000),
        1 => (kbps * 320 / 147 + codigo % 2, 44_100),
        _ => (kbps * 3, 32_000),
    };
    Some((palabras * 2, frecuencia))
}

/// CRC de 16 bits (x¹⁶+x¹⁵+x²+1): sobre una trama entera tras la marca da 0.
fn crc(d: &[u8]) -> u16 {
    d.iter().fold(0u16, |mut c, &b| {
        c ^= u16::from(b) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 { c << 1 ^ 0x8005 } else { c << 1 };
        }
        c
    })
}

/// Las mantisas agrupadas, que se reparten entre canales de un bloque (7.3.5).
#[derive(Default)]
struct Grupos {
    tres: [f32; 2],
    de_tres: usize,
    cinco: [f32; 2],
    de_cinco: usize,
    once: f32,
    de_once: usize,
}

impl Grupos {
    fn tomar(&mut self, b: &mut Bits, bap: u8) -> f32 {
        match bap {
            1 => {
                if self.de_tres > 0 {
                    self.de_tres -= 1;
                    return self.tres[1 - self.de_tres];
                }
                let c = b.leer(5);
                let v = |m: u32| (m.min(2) as f32 - 1.0) * (2.0 / 3.0);
                (self.tres, self.de_tres) = ([v(c % 9 / 3), v(c % 3)], 2);
                v(c / 9)
            }
            2 => {
                if self.de_cinco > 0 {
                    self.de_cinco -= 1;
                    return self.cinco[1 - self.de_cinco];
                }
                let c = b.leer(7);
                let v = |m: u32| (m.min(4) as f32 - 2.0) * (2.0 / 5.0);
                (self.cinco, self.de_cinco) = ([v(c % 25 / 5), v(c % 5)], 2);
                v(c / 25)
            }
            3 => (b.leer(3).min(6) as f32 - 3.0) * (2.0 / 7.0),
            4 => {
                if self.de_once > 0 {
                    self.de_once = 0;
                    return self.once;
                }
                let c = b.leer(7);
                let v = |m: u32| (m.min(10) as f32 - 5.0) * (2.0 / 11.0);
                (self.once, self.de_once) = (v(c % 11), 1);
                v(c / 11)
            }
            5 => (b.leer(4).min(14) as f32 - 7.0) * (2.0 / 15.0),
            _ => {
                // Fracción en complemento a dos.
                let bits = match bap {
                    14 => 14,
                    15 => 16,
                    n => u32::from(n) - 1,
                };
                let v = (b.leer(bits) << (32 - bits)) as i32;
                v as f32 / 2_147_483_648.0
            }
        }
    }
}

/// `exps[desde..]` a partir de grupos de tres diferencias (7.1.3).
fn exponentes(
    b: &mut Bits,
    exps: &mut [u8; N],
    desde: usize,
    grupos: usize,
    tamano: usize,
    absoluto: i32,
) -> Result<(), &'static str> {
    let (mut previo, mut bin) = (absoluto, desde);
    for _ in 0..grupos {
        let g = b.leer(7) as i32;
        for m in [g / 25, g % 25 / 5, g % 5] {
            previo += m - 2;
            if g > 124 || !(0..=24).contains(&previo) {
                return Err("un exponente fuera de rango");
            }
            for _ in 0..tamano {
                if let Some(e) = exps.get_mut(bin) {
                    *e = previo as u8;
                }
                bin += 1;
            }
        }
    }
    Ok(())
}

fn lowcomp(a: i32, b0: i32, b1: i32, banda: usize) -> i32 {
    let (tope, menos) = match banda {
        0..7 => (384, 64),
        7..20 => (320, 64),
        _ => return (a - 128).max(0),
    };
    if b0 + 256 == b1 {
        tope
    } else if b0 > b1 {
        (a - menos).max(0)
    } else {
        a
    }
}

/// El reparto de bits de un canal (7.2.2), de sus exponentes a `bap`.
fn repartir(c: &mut Canal, p: &Parametros, frecuencia: usize, inicio: usize, acople: bool) {
    let fin = c.fin.min(253);
    let offset = (((p.csnr - 15) << 4) + c.fsnr) << 2;
    if inicio >= fin {
        return;
    }
    let (de_bin, comienzo) = &BANDAS;
    let psd = |bin: usize| 3072 - (i32::from(c.exps[bin]) << 7);
    let (primera, ultima) = (usize::from(de_bin[inicio]), usize::from(de_bin[fin - 1]) + 1);
    // Suma de logaritmos por banda.
    let mut banda = [0i32; 50];
    for k in primera..ultima {
        let (a, z) = (usize::from(comienzo[k]).max(inicio), usize::from(comienzo[k + 1]).min(fin));
        let mut v = psd(a);
        for bin in a + 1..z {
            let d = v - psd(bin);
            let suma = i32::from(LATAB[(d.unsigned_abs() >> 1).min(255) as usize]);
            v = v.max(psd(bin)) + suma;
        }
        banda[k] = v;
    }
    // La excitación.
    let mut excita = [0i32; 50];
    let (mut fast, mut slow) = (p.fastleak, p.slowleak);
    let mut desde = primera;
    if !acople {
        let mut bajo = 0;
        bajo = lowcomp(bajo, banda[0], banda[1], 0);
        excita[0] = banda[0] - c.fgain - bajo;
        bajo = lowcomp(bajo, banda[1], banda[2], 1);
        excita[1] = banda[1] - c.fgain - bajo;
        let mut sigue = 7;
        for k in 2..7 {
            // La última banda del canal de graves no tiene siguiente.
            let ultima_de_graves = ultima == 7 && k == 6;
            if !ultima_de_graves {
                bajo = lowcomp(bajo, banda[k], banda[k + 1], k);
            }
            fast = banda[k] - c.fgain;
            slow = banda[k] - p.sgain;
            excita[k] = fast - bajo;
            if !ultima_de_graves && banda[k] <= banda[k + 1] {
                sigue = k + 1;
                break;
            }
        }
        for k in sigue..ultima.min(22) {
            if !(ultima == 7 && k == 6) {
                bajo = lowcomp(bajo, banda[k], banda[k + 1], k);
            }
            fast = (fast - p.fdecay).max(banda[k] - c.fgain);
            slow = (slow - p.sdecay).max(banda[k] - p.sgain);
            excita[k] = (fast - bajo).max(slow);
        }
        desde = 22;
    }
    for k in desde..ultima {
        fast = (fast - p.fdecay).max(banda[k] - c.fgain);
        slow = (slow - p.sdecay).max(banda[k] - p.sgain);
        excita[k] = fast.max(slow);
    }
    // La máscara, con el umbral de audición y los ajustes de la trama.
    let mut mascara = [0i32; 50];
    for k in primera..ultima {
        let mut e = excita[k];
        if banda[k] < p.dbknee {
            e += (p.dbknee - banda[k]) >> 2;
        }
        mascara[k] = e.max(i32::from(HTH[k][frecuencia]));
    }
    let mut k = 0;
    for &(salto, largo, ajuste) in c.dba.iter().take(c.tramos) {
        k += usize::from(salto);
        let delta = (i32::from(ajuste) - if ajuste >= 4 { 3 } else { 4 }) << 7;
        for _ in 0..largo {
            if let Some(m) = mascara.get_mut(k) {
                *m += delta;
            }
            k += 1;
        }
    }
    for k in primera..ultima {
        let m = ((mascara[k] - offset - p.floor).max(0) & 0x1fe0) + p.floor;
        for bin in usize::from(comienzo[k]).max(inicio)..usize::from(comienzo[k + 1]).min(fin) {
            c.bap[bin] = BAPTAB[((psd(bin) - m) >> 5).clamp(0, 63) as usize];
        }
    }
}

impl Default for Ac3 {
    fn default() -> Ac3 {
        Ac3 { imdct: Imdct::nueva(), retardo: [[0.0; N]; 5], azar: 1 }
    }
}

impl Ac3 {
    fn ruido(&mut self) -> f32 {
        // Desplazamiento con realimentación de periodo máximo.
        for _ in 0..8 {
            let bit = (self.azar ^ self.azar >> 2 ^ self.azar >> 3 ^ self.azar >> 5) & 1;
            self.azar = self.azar >> 1 | bit << 15;
        }
        f32::from(self.azar as i16) * (0.707 / 32768.0)
    }

    /// Decodifica una trama entera y añade sus 1536 cuadros estéreo.
    pub fn trama(&mut self, d: &[u8], salida: &mut Vec<i16>) -> Result<(), &'static str> {
        let (largo, _) = cabecera(d).ok_or("no es una trama AC-3")?;
        let d = d.get(..largo).ok_or("una trama AC-3 cortada")?;
        if crc(&d[2..]) != 0 {
            return Err("una trama AC-3 dañada (CRC)");
        }
        let mut b = Bits::nuevo(d);
        b.saltar(32);
        let frecuencia = b.leer(2) as usize;
        b.saltar(6 + 5 + 3);
        let acmod = b.leer(3) as usize;
        let nf = NFCHANS[acmod];
        // Niveles de la mezcla a dos (tablas 5.9 y 5.10); el reservado, el medio.
        let mut clev = 0.707;
        let mut slev = 0.707;
        if acmod & 1 != 0 && acmod != 1 {
            clev = [0.707, 0.595, 0.5, 0.595][b.leer(2) as usize];
        }
        if acmod & 4 != 0 {
            slev = [0.707, 0.5, 0.0, 0.5][b.leer(2) as usize];
        }
        if acmod == 2 {
            b.saltar(2);
        }
        let lfe = b.leer(1) != 0;
        for _ in 0..if acmod == 0 { 2 } else { 1 } {
            b.saltar(5); // dialnorm
            for bits in [8, 8, 7] {
                // compr, langcod y la información de producción.
                if b.leer(1) != 0 {
                    b.saltar(bits);
                }
            }
        }
        b.saltar(2);
        for _ in 0..2 {
            if b.leer(1) != 0 {
                b.saltar(14);
            }
        }
        if b.leer(1) != 0 {
            let n = b.leer(6) as usize + 1;
            b.saltar(n * 8);
        }
        let mut t = Trama {
            ch: [CANAL; CANALES],
            p: Parametros::default(),
            ganancia: [1.0; 2],
            cplinu: false,
            chincpl: [false; 5],
            phsflginu: false,
            cplbegf: 0,
            cplstrt: 0,
            cplend: 0,
            banda_de: [0; 18],
            ncplbnd: 0,
            cplco: [[0.0; 18]; 5],
            fase: [false; 18],
            rematflg: [false; 4],
        };
        for _ in 0..6 {
            self.bloque(&mut b, &mut t, acmod, nf, lfe, frecuencia, (clev, slev), salida)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn bloque(
        &mut self,
        b: &mut Bits,
        t: &mut Trama,
        acmod: usize,
        nf: usize,
        lfe: bool,
        frecuencia: usize,
        (clev, slev): (f32, f32),
        salida: &mut Vec<i16>,
    ) -> Result<(), &'static str> {
        let mut cortos = [false; 5];
        let mut ruido = [false; 5];
        for c in cortos.iter_mut().take(nf) {
            *c = b.leer(1) != 0;
        }
        for r in ruido.iter_mut().take(nf) {
            *r = b.leer(1) != 0;
        }
        for i in 0..if acmod == 0 { 2 } else { 1 } {
            if b.leer(1) != 0 {
                // 7.7.1: tres bits de exponente con signo y cinco de fracción.
                let v = b.leer(8) as u8 as i8;
                let exponente = i32::from(v >> 5);
                let fraccion = (32 + (v as u8 & 31)) as f32 / 32.0;
                t.ganancia[i] = fraccion * if exponente < 0 { 1.0 / (1 << -exponente) as f32 } else { (1 << exponente) as f32 };
            }
        }
        // Estrategia de acoplamiento.
        if b.leer(1) != 0 {
            t.cplinu = b.leer(1) != 0;
            t.chincpl = [false; 5];
            t.phsflginu = false;
            if t.cplinu {
                for c in t.chincpl.iter_mut().take(nf) {
                    *c = b.leer(1) != 0;
                }
                if acmod == 2 {
                    t.phsflginu = b.leer(1) != 0;
                }
                t.cplbegf = b.leer(4) as usize;
                let cplendf = b.leer(4) as usize;
                let subbandas = (cplendf + 3).checked_sub(t.cplbegf).filter(|&n| n >= 1).ok_or("un acoplamiento vacío")?;
                t.cplstrt = 37 + 12 * t.cplbegf;
                t.cplend = 37 + 12 * (cplendf + 3);
                if subbandas > 18 || t.cplend > 253 {
                    return Err("un acoplamiento demasiado ancho");
                }
                let mut banda = 0;
                for s in 1..subbandas {
                    if b.leer(1) == 0 {
                        banda += 1;
                    }
                    t.banda_de[s] = banda;
                }
                t.banda_de[0] = 0;
                t.ncplbnd = banda + 1;
            }
        }
        if t.cplinu {
            let mut nuevas = false;
            for ch in 0..nf {
                if t.chincpl[ch] && b.leer(1) != 0 {
                    nuevas |= ch < 2;
                    let maestro = 3 * b.leer(2);
                    for bnd in 0..t.ncplbnd {
                        let e = b.leer(4);
                        let m = b.leer(4) as f32;
                        let m = if e == 15 { m / 16.0 } else { (m + 16.0) / 32.0 };
                        t.cplco[ch][bnd] = m / (1u64 << (e + maestro)) as f32;
                    }
                }
            }
            if acmod == 2 && t.phsflginu && nuevas {
                for bnd in 0..t.ncplbnd {
                    t.fase[bnd] = b.leer(1) != 0;
                }
            }
        }
        // Estrategia de rematrizado (7.5).
        if acmod == 2 && b.leer(1) != 0 {
            let cuantas = match () {
                _ if !t.cplinu || t.cplbegf > 2 => 4,
                _ if t.cplbegf > 0 => 3,
                _ => 2,
            };
            t.rematflg = [false; 4];
            for f in t.rematflg.iter_mut().take(cuantas) {
                *f = b.leer(1) != 0;
            }
        }
        // Estrategias de exponentes y los exponentes.
        let mut estrategia = [0u32; CANALES];
        if t.cplinu {
            estrategia[CPL] = b.leer(2);
        }
        for e in estrategia.iter_mut().take(nf) {
            *e = b.leer(2);
        }
        if lfe {
            estrategia[LFE] = b.leer(1);
        }
        for ch in 0..nf {
            let acoplado = t.cplinu && t.chincpl[ch];
            if acoplado {
                t.ch[ch].fin = t.cplstrt;
            } else if estrategia[ch] != 0 {
                let ancho = b.leer(6) as usize;
                if ancho > 60 {
                    return Err("un ancho de banda fuera de rango");
                }
                t.ch[ch].fin = 37 + 3 * (ancho + 12);
            }
        }
        let tamano = |e: u32| 1usize << (e - 1);
        if t.cplinu && estrategia[CPL] != 0 {
            let absoluto = (b.leer(4) << 1) as i32;
            let g = tamano(estrategia[CPL]);
            t.ch[CPL].fin = t.cplend;
            exponentes(b, &mut t.ch[CPL].exps, t.cplstrt, (t.cplend - t.cplstrt) / (3 * g), g, absoluto)?;
        }
        for ch in 0..nf {
            if estrategia[ch] != 0 {
                let c = &mut t.ch[ch];
                let g = tamano(estrategia[ch]);
                let absoluto = b.leer(4) as i32;
                c.exps[0] = absoluto as u8;
                let grupos = (c.fin - 1 + (3 * g - 3)) / (3 * g);
                exponentes(b, &mut c.exps, 1, grupos, g, absoluto)?;
                b.saltar(2); // gainrng
            }
        }
        if lfe {
            t.ch[LFE].fin = 7;
            if estrategia[LFE] != 0 {
                let absoluto = b.leer(4) as i32;
                t.ch[LFE].exps[0] = absoluto as u8;
                exponentes(b, &mut t.ch[LFE].exps, 1, 2, 1, absoluto)?;
            }
        }
        // Parámetros del reparto de bits.
        if b.leer(1) != 0 {
            t.p.sdecay = SLOWDEC[b.leer(2) as usize];
            t.p.fdecay = FASTDEC[b.leer(2) as usize];
            t.p.sgain = SLOWGAIN[b.leer(2) as usize];
            t.p.dbknee = DBPBTAB[b.leer(2) as usize];
            t.p.floor = FLOORTAB[b.leer(3) as usize];
        }
        if b.leer(1) != 0 {
            t.p.csnr = b.leer(6) as i32;
            let cuales = [(CPL, t.cplinu)].into_iter().chain((0..nf).map(|c| (c, true))).chain([(LFE, lfe)]);
            for (ch, esta) in cuales {
                if esta {
                    t.ch[ch].fsnr = b.leer(4) as i32;
                    t.ch[ch].fgain = FASTGAIN[b.leer(3) as usize];
                }
            }
        }
        if t.cplinu && b.leer(1) != 0 {
            t.p.fastleak = (b.leer(3) << 8) as i32 + 768;
            t.p.slowleak = (b.leer(3) << 8) as i32 + 768;
        }
        // Ajustes de la máscara.
        if b.leer(1) != 0 {
            let mut modo = [2u32; CANALES];
            if t.cplinu {
                modo[CPL] = b.leer(2);
            }
            for m in modo.iter_mut().take(nf) {
                *m = b.leer(2);
            }
            for ch in [CPL].into_iter().chain(0..nf) {
                if ch == CPL && !t.cplinu {
                    continue;
                }
                match modo[ch] {
                    1 => {
                        let n = b.leer(3) as usize + 1;
                        for d in t.ch[ch].dba.iter_mut().take(n) {
                            *d = (b.leer(5) as u8, b.leer(4) as u8, b.leer(3) as u8);
                        }
                        t.ch[ch].tramos = n;
                    }
                    0 => {}
                    _ => t.ch[ch].tramos = 0,
                }
            }
        }
        if b.leer(1) != 0 {
            let n = b.leer(9) as usize;
            b.saltar(n * 8);
        }
        // El reparto. Sin ninguna relación señal/ruido no hay bits.
        let usados = (0..nf).chain(t.cplinu.then_some(CPL)).chain(lfe.then_some(LFE));
        let nada = t.p.csnr == 0 && usados.clone().all(|ch| t.ch[ch].fsnr == 0);
        for ch in usados {
            let p = Parametros { fastleak: 0, slowleak: 0, ..t.p };
            let (p, inicio, acople) = if ch == CPL { (t.p, t.cplstrt, true) } else { (p, 0, false) };
            if nada {
                t.ch[ch].bap = [0; N];
            } else {
                repartir(&mut t.ch[ch], &p, frecuencia, inicio, acople);
            }
        }
        // Las mantisas; las del acoplamiento van tras el primer canal acoplado.
        let mut grupos = Grupos::default();
        let mut leido_acople = false;
        for ch in (0..nf).chain(lfe.then_some(LFE)) {
            let c = &mut t.ch[ch];
            c.mant = [0.0; N];
            let con_ruido = ch != LFE && ruido[ch];
            for bin in 0..c.fin.min(N) {
                let v = match c.bap[bin] {
                    0 if con_ruido => self.ruido(),
                    0 => 0.0,
                    bap => grupos.tomar(b, bap),
                };
                c.mant[bin] = v / (1u32 << c.exps[bin].min(24)) as f32;
            }
            if ch != LFE && t.cplinu && t.chincpl[ch] && !leido_acople {
                leido_acople = true;
                let c = &mut t.ch[CPL];
                for bin in t.cplstrt..t.cplend {
                    c.mant[bin] = if c.bap[bin] == 0 { 0.0 } else { grupos.tomar(b, c.bap[bin]) };
                }
            }
        }
        if b.agotado() {
            return Err("un bloque AC-3 más corto de lo que dice");
        }
        // Desacoplamiento (7.4): el ruido es propio de cada canal.
        for ch in 0..nf {
            if !(t.cplinu && t.chincpl[ch]) {
                continue;
            }
            for bin in t.cplstrt..t.cplend {
                let bnd = t.banda_de[(bin - t.cplstrt) / 12];
                let mut v = t.ch[CPL].mant[bin];
                if t.ch[CPL].bap[bin] == 0 && ruido[ch] {
                    v = self.ruido();
                }
                let signo = if ch == 1 && t.phsflginu && t.fase[bnd] { -8.0 } else { 8.0 };
                t.ch[ch].mant[bin] = v * t.cplco[ch][bnd] * signo / (1u32 << t.ch[CPL].exps[bin].min(24)) as f32;
            }
            t.ch[ch].fin = t.cplend;
        }
        // Rematrizado: suma y diferencia.
        if acmod == 2 {
            let tope = t.ch[0].fin.min(t.ch[1].fin);
            for (i, (desde, hasta)) in [(13, 25), (25, 37), (37, 61), (61, 253)].into_iter().enumerate() {
                if t.rematflg[i] {
                    for bin in desde..hasta.min(tope) {
                        let (l, r) = (t.ch[0].mant[bin], t.ch[1].mant[bin]);
                        (t.ch[0].mant[bin], t.ch[1].mant[bin]) = (l + r, l - r);
                    }
                }
            }
        }
        // Los acoplados vuelven a su fin propio para el bloque siguiente.
        for ch in 0..nf {
            if t.cplinu && t.chincpl[ch] {
                t.ch[ch].fin = t.cplstrt;
            }
        }
        // La mezcla a dos (7.8.2), repartiendo el margen entre lo que entra.
        let (c, s) = (clev, slev);
        let un_surround = s * 0.707;
        let pesos: [(f32, f32); 5] = {
            let (l, r, m, n) = ((1.0, 0.0), (0.0, 1.0), (c, c), (0.0, 0.0));
            match acmod {
                0 => [l, r, n, n, n],
                1 => [(1.0, 1.0), n, n, n, n],
                2 => [l, r, n, n, n],
                3 => [l, m, r, n, n],
                4 => [l, r, (un_surround, un_surround), n, n],
                5 => [l, m, r, (un_surround, un_surround), n],
                6 => [l, r, (s, 0.0), (0.0, s), n],
                _ => [l, m, r, (s, 0.0), (0.0, s)],
            }
        };
        let total = pesos.iter().take(nf).map(|p| p.0).sum::<f32>().max(1.0);
        let mut mezcla = [[0.0f32; N]; 2];
        let mut x = [0.0f32; 2 * N];
        for ch in 0..nf {
            let mut coef = t.ch[ch].mant;
            let g = t.ganancia[if acmod == 0 { ch.min(1) } else { 0 }];
            coef.iter_mut().for_each(|v| *v *= g);
            self.imdct.bloque(&coef, cortos[ch], &mut x);
            let (izq, der) = (pesos[ch].0 / total, pesos[ch].1 / total);
            for n in 0..N {
                let v = 2.0 * (x[n] + self.retardo[ch][n]);
                self.retardo[ch][n] = x[N + n];
                mezcla[0][n] += v * izq;
                mezcla[1][n] += v * der;
            }
        }
        salida.reserve(2 * N);
        for n in 0..N {
            for canal in &mezcla {
                salida.push((canal[n] * 32767.0).clamp(-32768.0, 32767.0) as i16);
            }
        }
        Ok(())
    }
}
