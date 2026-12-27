//! Las cuentas que comparten las formas de EEPROM: interpolar entre los canales
//! calibrados, construir la curva de tensión contra potencia y buscar las
//! potencias objetivo. Las potencias de las curvas van en cuartos de dBm y las
//! de las tasas en medios dBm.

use crate::regulacion::frecuencia;

pub const PDADC: usize = 128;

/// Puntos de una curva interpolada, de medio en medio dBm.
const PUNTOS: usize = 64;

pub fn interpolar(x: i32, x1: i32, x2: i32, y1: i32, y2: i32) -> i32 {
    if x1 == x2 {
        return y1;
    }
    ((x - x1) * y2 + (x2 - x) * y1) / (x2 - x1)
}

/// Entre qué dos entradas de `lista` (creciente) cae `objetivo`.
pub fn rodear(objetivo: u8, lista: &[u8]) -> (usize, usize) {
    let n = lista.len();
    if n == 0 || objetivo <= lista[0] {
        return (0, 0);
    }
    if objetivo >= lista[n - 1] {
        return (n - 1, n - 1);
    }
    for i in 0..n - 1 {
        if lista[i] == objetivo {
            return (i, i);
        }
        if objetivo < lista[i + 1] {
            return (i, i + 1);
        }
    }
    (n - 1, n - 1)
}

/// La curva de `vpd` entre `minimo` y `maximo` de potencia.
fn curva(minimo: u8, maximo: u8, pwr: &[u8], vpd: &[u8], salida: &mut [u8; PUNTOS]) -> usize {
    let n = pwr.len().min(vpd.len());
    let puntos = (usize::from(maximo.saturating_sub(minimo)) / 2 + 1).min(PUNTOS);
    for (i, s) in salida.iter_mut().enumerate().take(puntos) {
        let p = minimo.saturating_add((i as u8).saturating_mul(2));
        *s = match n {
            0 => 0,
            1 => vpd[0],
            _ => {
                let (mut izq, mut der) = rodear(p, &pwr[..n]);
                der = der.max(1);
                if izq == n - 1 {
                    izq = n - 2;
                }
                interpolar(p.into(), pwr[izq].into(), pwr[der].into(), vpd[izq].into(), vpd[der].into()) as u8
            }
        };
    }
    puntos
}

/// Los datos de calibración de un canal: por cada ganancia del detector, sus
/// puntos de potencia y la lectura que dio cada uno.
#[derive(Clone, Copy, Default)]
pub struct Pier<'a> {
    pub pwr: [&'a [u8]; 4],
    pub vpd: [&'a [u8]; 4],
}

pub struct Curvas {
    pub limites: [u16; 4],
    pub pdadc: [u8; PDADC],
}

/// Interpola las curvas en `codigo` (canal codificado) y arma la tabla que
/// convierte la lectura del detector en potencia, con los cortes entre
/// ganancias. `corte_fijo` es lo que se pone en los cortes que sobran.
#[allow(clippy::too_many_arguments)]
pub fn curvas<'a>(
    codigo: u8,
    canales: &[u8],
    pier: impl Fn(usize) -> Pier<'a>,
    ganancias: usize,
    solape: u16,
    desde_9280: bool,
    corte_fijo: Option<u16>,
) -> Curvas {
    let mut salida = Curvas { limites: [0; 4], pdadc: [0; PDADC] };
    let ganancias = ganancias.min(4);
    let calibrados = canales.iter().take_while(|&&c| c != 0xff).count();
    if calibrados == 0 || ganancias == 0 {
        return salida;
    }
    let (izq, der) = rodear(codigo, &canales[..calibrados]);
    let (a, b) = (pier(izq), pier(der));
    let mut minimo = [0u8; 4];
    let mut maximo = [0u8; 4];
    let mut curva_i = [[0u8; PUNTOS]; 4];
    for g in 0..ganancias {
        let (pa, pb) = (a.pwr[g], b.pwr[g]);
        let primero = |l: &[u8]| l.first().copied().unwrap_or(0);
        let ultimo = |l: &[u8]| l.last().copied().unwrap_or(0);
        minimo[g] = primero(pa).max(primero(pb));
        maximo[g] = ultimo(pa).min(ultimo(pb)).max(minimo[g]);
        let n = curva(minimo[g], maximo[g], pa, a.vpd[g], &mut curva_i[g]);
        if izq != der {
            let mut otra = [0u8; PUNTOS];
            curva(minimo[g], maximo[g], pb, b.vpd[g], &mut otra);
            for (v, o) in curva_i[g].iter_mut().zip(otra).take(n) {
                *v = interpolar(codigo.into(), canales[izq].into(), canales[der].into(), (*v).into(), o.into()) as u8;
            }
        }
    }

    let mut k = 0;
    let mut hechas = 0;
    for g in 0..ganancias {
        let corte = if g == ganancias - 1 {
            u16::from(maximo[g]) / 2
        } else {
            (u16::from(maximo[g]) + u16::from(minimo[g + 1])) / 4
        };
        salida.limites[g] = corte.min(63);
        let medio_min = i32::from(minimo[g] / 2);
        let mut ss = if g == 0 {
            if desde_9280 { -medio_min } else { 0 }
        } else {
            i32::from(salida.limites[g - 1]) - medio_min - i32::from(solape) + 1
        };
        let v = &curva_i[g];
        let puntos = (usize::from(maximo[g] - minimo[g]) / 2 + 1).min(PUNTOS);
        let paso = (i32::from(v[1]) - i32::from(v[0])).max(1);
        while ss < 0 && k < PDADC - 1 {
            salida.pdadc[k] = (i32::from(v[0]) + ss * paso).clamp(0, 255) as u8;
            k += 1;
            ss += 1;
        }
        let objetivo = i32::from((i32::from(salida.limites[g]) + i32::from(solape) - medio_min) as u8);
        let tope = objetivo.min(puntos as i32);
        while ss < tope && k < PDADC - 1 {
            salida.pdadc[k] = v[(ss.max(0) as usize).min(PUNTOS - 1)];
            k += 1;
            ss += 1;
        }
        let paso = if puntos >= 2 { (i32::from(v[puntos - 1]) - i32::from(v[puntos - 2])).max(1) } else { 1 };
        if objetivo >= tope {
            while ss <= objetivo && k < PDADC - 1 {
                let valor = i32::from(v[puntos - 1]) + (ss - tope + 1) * paso;
                salida.pdadc[k] = valor.clamp(0, 255) as u8;
                k += 1;
                ss += 1;
            }
        }
        hechas = g + 1;
    }
    let sobra = corte_fijo.unwrap_or(salida.limites[hechas - 1]);
    for c in salida.limites.iter_mut().skip(hechas) {
        *c = sobra;
    }
    let ultimo = if k > 0 { salida.pdadc[k - 1] } else { 0 };
    for p in salida.pdadc.iter_mut().skip(k) {
        *p = ultimo;
    }
    salida
}

/// Potencias objetivo en `mhz`: `tabla` son entradas de un canal codificado y
/// `N` potencias. Entre dos canales se interpola; fuera, vale el extremo.
pub fn objetivo<const N: usize>(tabla: &[u8], mhz: u16, es_2g: bool) -> [u8; N] {
    let entradas: alloc::vec::Vec<&[u8]> = tabla.chunks_exact(N + 1).take_while(|e| e[0] != 0xff).collect();
    let potencias = |e: &[u8]| {
        let mut p = [0u8; N];
        p.copy_from_slice(&e[1..]);
        p
    };
    let Some(primera) = entradas.first() else {
        return [0; N];
    };
    if mhz <= frecuencia(primera[0], es_2g) {
        return potencias(primera);
    }
    for (i, e) in entradas.iter().enumerate() {
        let f = frecuencia(e[0], es_2g);
        if mhz == f {
            return potencias(e);
        }
        if mhz < f && i > 0 {
            let antes = entradas[i - 1];
            let fa = frecuencia(antes[0], es_2g);
            if mhz > fa {
                let mut p = [0u8; N];
                for (j, q) in p.iter_mut().enumerate() {
                    *q = interpolar(mhz.into(), fa.into(), f.into(), antes[1 + j].into(), e[1 + j].into()) as u8;
                }
                return p;
            }
        }
    }
    potencias(entradas[entradas.len() - 1])
}

/// Lo que puede usar cada cadena: al límite se le quitan la ganancia de la
/// antena y lo que suman las cadenas juntas.
pub fn potencia_por_cadena(limite: u8, antena: u8, cadenas: u32) -> u8 {
    let suma = match cadenas {
        2 => 6,
        3 => 10,
        _ => 0,
    };
    limite.saturating_sub(antena.saturating_add(suma)).min(63)
}
