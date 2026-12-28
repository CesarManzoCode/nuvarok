//! Con cuánta potencia sale cada tasa: la base de la memoria de fábrica según el
//! grupo de canales, más el ajuste por tasa de las tablas del fabricante,
//! recortado por el límite de la norma que rige. En unidades del índice del chip.

use realtek_wifi::Contenedor;
use realtek_wifi::datos::palabra;

use crate::chip::Parametros;
use crate::efuse::POTENCIAS_CAMINO;

/// Las tasas como las numera el chip.
pub const TASA_1M: u8 = 0;
pub const TASA_11M: u8 = 3;
pub const TASA_6M: u8 = 4;
pub const TASA_MCS0: u8 = 12;
pub const TASA_VHT1: u8 = 44;
const TASAS: usize = 84;

/// Secciones de tasas: CCK, OFDM, HT de 1 y 2 flujos, VHT de 1 y 2, y las de 3
/// y 4.
const SECCIONES: usize = 10;
pub const RANGOS: [(u8, u8); SECCIONES] = [(0, 4), (4, 8), (12, 8), (20, 8), (44, 10), (54, 10), (28, 8), (36, 8), (64, 10), (74, 10)];

/// La norma «mundial»: el mínimo de todas.
pub const REGD_MUNDIAL: u8 = 12;
/// La que se usa en lugar de una que la tabla no trae.
const SUPLENTES: [(u8, u8); 9] = [(3, 0), (4, 2), (5, 2), (6, 0), (7, 2), (8, 0), (9, 2), (10, 2), (11, 2)];

/// La norma de un país, para 2,4 y 5 GHz.
pub fn norma_de(pais: [u8; 2]) -> (u8, u8) {
    static PAISES: &[u8] = include_bytes!("../datos/regiones.bin");
    PAISES
        .chunks_exact(4)
        .find(|f| f[0] == pais[0] && f[1] == pais[1])
        .map_or((REGD_MUNDIAL, REGD_MUNDIAL), |f| (f[2], f[3]))
}

fn seccion(tasa: u8) -> Option<usize> {
    RANGOS.iter().position(|&(desde, n)| tasa >= desde && tasa < desde + n)
}

/// El grupo de canales con una misma base en la memoria de fábrica.
fn grupo(canal: u8, cck: bool) -> usize {
    match canal {
        1..=2 => 0,
        3..=5 => 1,
        6..=8 => 2,
        9..=11 => 3,
        12..=13 => 4,
        14 => if cck { 5 } else { 4 },
        36..=43 => 0,
        44..=50 => 1,
        52..=58 => 2,
        60..=64 => 3,
        100..=106 => 4,
        108..=114 => 5,
        116..=122 => 6,
        124..=130 => 7,
        132..=138 => 8,
        139..=144 => 9,
        149..=155 => 10,
        156..=161 => 11,
        162..=171 => 12,
        _ => 13,
    }
}

/// Número de canal de la posición `i` de las tablas de límites.
fn indice_canal(g5: bool, canal: u8) -> Option<usize> {
    if !g5 {
        return (1..=14).contains(&canal).then(|| usize::from(canal - 1));
    }
    let n = usize::from(canal);
    match canal {
        36..=64 if canal % 2 == 0 => Some((n - 36) / 2),
        100..=144 if canal % 2 == 0 => Some(15 + (n - 100) / 2),
        149..=177 if canal % 2 == 1 => Some(38 + (n - 149) / 2),
        _ => None,
    }
}

/// Las diferencias vienen en medios bytes con signo.
fn bajo(b: u8) -> i16 {
    i16::from(((b << 4) as i8) >> 4)
}

fn alto(b: u8) -> i16 {
    i16::from((b as i8) >> 4)
}

pub struct Potencias {
    /// Ajuste de cada tasa respecto de la base de su sección: [banda][cadena].
    por_tasa: [[[i8; TASAS]; 4]; 2],
    bases: [[i8; SECCIONES]; 2],
    limites: &'static [u8],
    maxima: i16,
    factor: i16,
    /// El índice más alto que se deja usar: el máximo, o lo que pida el usuario.
    tope: i16,
}

/// Dónde se está emitiendo.
#[derive(Clone, Copy, Default)]
pub struct Emision {
    pub g5: bool,
    /// 0 para 20, 1 para 40 y 2 para 80 MHz.
    pub ancho: u8,
    /// Número del canal central de cada ancho: 20 (el primario), 40 y 80.
    pub centros: [u8; 3],
    pub norma: u8,
}

fn de_decimal(b: u8) -> i8 {
    ((b >> 4) * 10 + (b & 0x0f)) as i8
}

/// Las tasas que ajusta un registro de las tablas por tasa: cada una con el byte
/// que le toca.
fn tasas_de(registro: u32, mascara: u32) -> ([(u8, u8); 4], usize) {
    let cuatro = |t: u8| ([(t, 0), (t + 1, 1), (t + 2, 2), (t + 3, 3)], 4);
    match registro {
        0x0e00 => cuatro(TASA_6M),
        0x0e04 => cuatro(8),
        0x0e08 => ([(TASA_1M, 1), (0, 0), (0, 0), (0, 0)], 1),
        0x086c if mascara == 0xffff_ff00 => ([(1, 1), (2, 2), (3, 3), (0, 0)], 3),
        0x086c => ([(TASA_11M, 0), (0, 0), (0, 0), (0, 0)], 1),
        0x0e10 => cuatro(TASA_MCS0),
        0x0e14 => cuatro(16),
        _ => {
            // Los bloques de cada cadena: 0xC20…, 0xE20…, 0x1820… y 0x1A20….
            let (base, desde) = match registro & 0xff {
                0x20..=0x4c => (0x20, registro & 0xff),
                0xd8..=0xe8 => (0xd8, registro & 0xff),
                _ => return ([(0, 0); 4], 0),
            };
            let paso = ((desde - base) / 4) as usize;
            let tabla: &[u8] = if base == 0x20 { &[0, 4, 8, 12, 16, 20, 24, 44, 48, 52, 56, 60] } else { &[28, 32, 64, 68, 72] };
            match tabla.get(paso) {
                Some(&t) => {
                    let (mut r, n) = cuatro(t);
                    // En 4C y E8 solo cuentan los bytes que dice la máscara.
                    let n = if mascara == 0xffff { 2 } else { n };
                    r[0].0 = t;
                    (r, n)
                }
                None => ([(0, 0); 4], 0),
            }
        }
    }
}

impl Potencias {
    pub fn cargar(par: &Parametros, pg: u8, lmt: u8) -> Option<Potencias> {
        let datos: Contenedor<'static> = par.contenedor()?;
        let tabla_pg = datos.bloque(0x200 + u16::from(pg))?;
        let limites = datos.bloque(0x300 + u16::from(lmt))?;
        let mut por_tasa = [[[0i8; TASAS]; 4]; 2];
        for f in tabla_pg.chunks_exact(16) {
            let banda = usize::from(f[0] & 1);
            let cadena = usize::from(f[1] & 3);
            let registro = palabra(f, 4);
            let mascara = palabra(f, 8);
            let valor = palabra(f, 12);
            let (tasas, n) = tasas_de(registro, mascara);
            for &(tasa, byte) in tasas.iter().take(n) {
                let b = (valor >> (8 * u32::from(byte))) as u8;
                let v = if par.por_tasa_en_decimal || matches!(registro, 0x0e08) || mascara == 0xff { de_decimal(b) } else { b as i8 };
                if let Some(x) = por_tasa[banda][cadena].get_mut(usize::from(tasa)) {
                    *x = v;
                }
            }
        }
        let mut bases = [[0i8; SECCIONES]; 2];
        for banda in 0..2 {
            for cadena in 0..4 {
                for (s, &(desde, n)) in RANGOS.iter().enumerate() {
                    // La base es la última tasa de la sección (MCS7 en VHT).
                    let ultima = usize::from(desde + if n == 10 { 7 } else { n - 1 });
                    let base = por_tasa[banda][cadena][ultima];
                    if cadena == 0 {
                        bases[banda][s] = base;
                    }
                    for t in usize::from(desde)..usize::from(desde + n) {
                        por_tasa[banda][cadena][t] = por_tasa[banda][cadena][t].saturating_sub(base);
                    }
                }
            }
        }
        Some(Potencias { por_tasa, bases, limites, maxima: i16::from(par.potencia_maxima), factor: i16::from(par.factor_potencia), tope: i16::from(par.potencia_maxima) })
    }

    /// El límite que dan las tablas para una sección, ancho y canal.
    fn de_tabla(&self, norma: u8, g5: bool, ancho: u8, s: usize, canal: u8) -> i16 {
        let maxima = self.maxima;
        if indice_canal(g5, canal).is_none() {
            return maxima;
        }
        let configurada = self.limites.chunks_exact(6).any(|f| f[0] == norma);
        let norma = if configurada || norma == REGD_MUNDIAL {
            norma
        } else {
            SUPLENTES
                .iter()
                .find(|x| x.0 == norma && self.limites.chunks_exact(6).any(|f| f[0] == x.1))
                .map_or(REGD_MUNDIAL, |x| x.1)
        };
        // {norma, banda, ancho, sección, canal, límite}.
        let mut limite = maxima;
        for f in self.limites.chunks_exact(6) {
            let de_la_norma = norma == REGD_MUNDIAL || f[0] == norma;
            if de_la_norma && (f[1] != 0) == g5 && f[2] == ancho && usize::from(f[3]) == s && f[4] == canal {
                limite = limite.min(i16::from(f[5] as i8).clamp(-maxima, maxima));
            }
        }
        limite
    }

    /// El ajuste máximo de la sección en esta emisión: el menor de los límites
    /// de 20 MHz hasta el ancho usado, respecto de la base de la sección.
    pub fn limite(&self, em: &Emision, s: usize) -> i16 {
        let ancho = match s {
            0 | 1 => 0,
            2 | 3 | 6 | 7 => em.ancho.min(1),
            _ => em.ancho,
        };
        let mut limite = self.maxima;
        for a in 0..=ancho {
            let canal = em.centros[usize::from(a.min(2))];
            let mut v = self.de_tabla(em.norma, em.g5, a, s, canal);
            // En 5 GHz, HT y VHT se prestan el límite que a uno le falte.
            if em.g5 && a <= 1 && v == self.maxima {
                let pareja = match s {
                    2 => Some(4),
                    3 => Some(5),
                    4 => Some(2),
                    5 => Some(3),
                    6 => Some(8),
                    7 => Some(9),
                    8 => Some(6),
                    9 => Some(7),
                    _ => None,
                };
                if let Some(p) = pareja {
                    v = self.de_tabla(em.norma, em.g5, a, p, canal);
                }
            }
            limite = limite.min(v);
        }
        if limite >= self.maxima { self.maxima } else { limite - i16::from(self.bases[usize::from(em.g5)][s]) }
    }

    /// La base de fábrica de una tasa en una cadena.
    fn base(&self, fabrica: &[u8; POTENCIAS_CAMINO], em: &Emision, tasa: u8) -> i16 {
        let en = |i: usize| fabrica.get(i).copied().unwrap_or(0xff);
        let canal = em.centros[usize::from(em.ancho.min(2))];
        let g = grupo(canal, tasa <= TASA_11M);
        let mcs = tasa >= TASA_MCS0;
        let flujos: usize = match tasa {
            12..=19 | 44..=53 => 1,
            20..=27 | 54..=63 => 2,
            28..=35 | 64..=73 => 3,
            _ => 4,
        };
        let f = self.factor;
        if !em.g5 {
            let mut p = i16::from(if tasa <= TASA_11M { en(g) } else { en(6 + g.min(4)) });
            if (TASA_6M..TASA_MCS0).contains(&tasa) {
                p += bajo(en(11)) * f;
            }
            if mcs && em.ancho == 0 {
                p += alto(en(11)) * f;
                for n in 2..=flujos {
                    p += bajo(en(12 + (n - 2) * 2)) * f;
                }
            } else if mcs {
                for n in 2..=flujos {
                    p += alto(en(12 + (n - 2) * 2)) * f;
                }
            }
            return p;
        }
        let de40 = |g: usize| i16::from(en(18 + g.min(13)));
        if !mcs {
            return de40(g) + bajo(en(32)) * f;
        }
        let mut p = de40(g);
        match em.ancho {
            0 => {
                p += alto(en(32)) * f;
                for n in 2..=flujos {
                    p += bajo(en(33 + n - 2)) * f;
                }
            }
            1 => {
                for n in 2..=flujos {
                    p += alto(en(33 + n - 2)) * f;
                }
            }
            _ => {
                p = (de40(g) + de40(g + 1)) / 2;
                for n in 1..=flujos {
                    p += alto(en(38 + n - 1)) * f;
                }
            }
        }
        p
    }

    /// El índice de potencia de una tasa en una cadena. `limite` es el de su
    /// sección (`Potencias::limite`).
    pub fn indice(&self, fabrica: &[u8; POTENCIAS_CAMINO], em: &Emision, cadena: usize, tasa: u8, limite: i16) -> u8 {
        let ajuste = i16::from(
            self.por_tasa[usize::from(em.g5)][cadena.min(3)].get(usize::from(tasa)).copied().unwrap_or(0),
        );
        let p = self.base(fabrica, em, tasa) + ajuste.min(limite);
        p.clamp(0, self.tope) as u8
    }

    /// Que ninguna tasa pase de `dbm`. Un índice son 0,5 dB, o 0,25 en el 8822C.
    pub fn no_pasar_de(&mut self, dbm: i8) {
        self.tope = (i16::from(dbm) << self.factor).clamp(0, self.maxima);
    }

    /// Los índices de todas las tasas de una cadena.
    pub fn de_cadena(&self, fabrica: &[u8; POTENCIAS_CAMINO], em: &Emision, cadena: usize) -> [u8; TASAS] {
        let mut limites = [0i16; SECCIONES];
        for (s, l) in limites.iter_mut().enumerate() {
            *l = self.limite(em, s);
        }
        let mut v = [0u8; TASAS];
        for (t, x) in v.iter_mut().enumerate() {
            if let Some(s) = seccion(t as u8) {
                *x = self.indice(fabrica, em, cadena, t as u8, limites[s]);
            }
        }
        v
    }
}
