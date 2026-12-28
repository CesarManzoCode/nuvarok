//! El color de lo que sale: la matriz de cada plano y la curva de salida,
//! aplicada después de mezclarlos.

use alloc::vec::Vec;

use super::calculo::{flotante, puntos_curva, PUNTOS_CURVA, REGION_INICIAL};
use super::registros::*;
use super::{doce, uno};
use crate::interfaz::R;

/// Una curva por color: valores de salida (65535 = máximo) para entradas
/// repartidas parejo entre 0 y el máximo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Curva {
    pub rojo: Vec<u16>,
    pub verde: Vec<u16>,
    pub azul: Vec<u16>,
}

impl Curva {
    pub fn revisar(&self) -> R<()> {
        let largos = [self.rojo.len(), self.verde.len(), self.azul.len()];
        if largos.iter().any(|l| !(2..=4096).contains(l)) {
            return Err(falla!("una curva de color lleva de 2 a 4096 valores; llegaron {:?}", largos));
        }
        Ok(())
    }
}

/// Carga `curva` en la mezcla `m`, o la quita con `None`. El aparato tiene dos
/// memorias: se llena la que no se usa y se cambia de una vez.
pub fn poner(p: Puerto, m: usize, curva: Option<&Curva>) -> R<()> {
    if uno::es(p) {
        return uno::curva(p, m, curva);
    }
    if doce::es(p) {
        return doce::curva(p, m, curva);
    }
    if let Some(sitio) = p.g.propio(|x| x.ogam) {
        return poner3(p, sitio, m, curva);
    }
    let o = |r| inst(r, PASO_OGAM, m);
    let Some(c) = curva else {
        p.e(o(OGAM_MODO), 0);
        return Ok(());
    };
    c.revisar()?;
    let energia = inst(MPCC_ENERGIA, PASO_MPCC, m);
    // Con el ahorro permitido (bit 2 en 0) la memoria de la curva duerme
    // mientras nadie la usa y no se puede escribir: se le prohíbe (E-198).
    p.c(energia, 7, 1 << 2);
    p.espera("dar energía a la curva", energia, 3 << 4, 0, 1_000)?;
    let usa_b = p.l(o(OGAM_MODO)) & 3 != 2;
    p.c(o(OGAM_RAM), 7 | 1 << 3, 7 | u32::from(usa_b) << 3);
    let r = |n: u32| o(OGAM_REGIONES + n + if usa_b { OGAM_RAM_B } else { 0 });

    cargar(c, |n, v| p.e(r(n), v), |v| p.e(o(OGAM_DATO), v), || p.e(o(OGAM_INDICE), 0));
    p.e(o(OGAM_MODO), if usa_b { 2 } else { 1 });
    Ok(())
}

/// Escribe una curva en una memoria: `registro` recibe el lugar desde el primer
/// registro de regiones, `empezar` pone el índice en cero y `dato` avanza solo.
pub(super) fn cargar(c: &Curva, registro: impl Fn(u32, u32), dato: impl Fn(u32), empezar: impl Fn()) {
    let colores = [puntos_curva(&c.rojo), puntos_curva(&c.verde), puntos_curva(&c.azul)];
    // Los registros van azul, verde, rojo.
    for (k, puntos) in colores.iter().rev().enumerate() {
        let k = k as u32;
        registro(k, flotante(1 << (32 - REGION_INICIAL), 12));
        // Antes de la primera región, una recta desde el cero.
        registro(3 + k, flotante(puntos[0] << REGION_INICIAL, 12));
        // Después del 1 se queda en el último valor.
        registro(6 + 2 * k, flotante(1 << 32, 10));
        registro(7 + 2 * k, flotante(puntos[PUNTOS_CURVA - 1], 10) << 16);
    }
    for par in 0..17u32 {
        registro(12 + par, region(2 * par) | region(2 * par + 1) << 16);
    }
    empezar();
    for n in 0..PUNTOS_CURVA {
        let siguiente = (n + 1).min(PUNTOS_CURVA - 1);
        for puntos in &colores {
            dato(flotante(puntos[n], 12));
        }
        for puntos in &colores {
            dato(diferencia(puntos[n], puntos[siguiente]));
        }
    }
}

/// Lo que va de un punto al siguiente. El bit 18 es el signo: una curva puede bajar.
pub(super) fn diferencia(a: u64, b: u64) -> u32 {
    flotante(a.abs_diff(b), 12) | u32::from(b < a) << 18
}

/// La región `n` de la curva: dónde empieza en la memoria y sus pasos, como
/// potencia de dos.
pub(super) fn region(n: u32) -> u32 {
    match n {
        0..=11 => n * 16 | 4 << 12,
        12 => 192 | 1 << 12,
        _ => 0,
    }
}

/// La curva desde la 3.0: el mismo formato, sin diferencias entre puntos, un
/// color cada vez y otra disposición de registros.
fn poner3(p: Puerto, s: Sitio, m: usize, curva: Option<&Curva>) -> R<()> {
    const RAM_B: u32 = 0x23;
    let Some(c) = curva else {
        p.ex(s, 0, m, 0);
        return Ok(());
    };
    c.revisar()?;
    let energia = inst(MPCC_ENERGIA, PASO_MPCC, m);
    p.c(energia, 7, 1 << 2);
    p.espera("dar energía a la curva", energia, 3 << 4, 0, 1_000)?;
    // Modo (8:7) y memoria (9) que se usan ahora: se llena la otra.
    let ahora = p.lx(s, 0, m);
    let usa_b = ahora >> 7 & 3 == 2 && ahora >> 9 & 1 == 0;
    let r = |n: u32| n + if usa_b { RAM_B } else { 0 };
    let colores = [puntos_curva(&c.rojo), puntos_curva(&c.verde), puntos_curva(&c.azul)];
    for (k, puntos) in colores.iter().rev().enumerate() {
        let k = k as u32;
        p.ex(s, r(4 + k), m, flotante(1 << (32 - REGION_INICIAL), 12));
        p.ex(s, r(7 + k), m, flotante(puntos[0] << REGION_INICIAL, 12));
        // La recta del principio sale del cero.
        p.ex(s, r(0xa + k), m, 0);
        p.ex(s, r(0xd + 2 * k), m, flotante(puntos[PUNTOS_CURVA - 1], 12));
        p.ex(s, r(0xe + 2 * k), m, flotante(1 << 32, 10));
        p.ex(s, r(0x13 + k), m, 0);
    }
    for par in 0..17u32 {
        p.ex(s, r(0x16 + par), m, region(2 * par) | region(2 * par + 1) << 16);
    }
    for (k, puntos) in colores.iter().enumerate() {
        p.cx(s, 3, m, 7 | 1 << 6, 4 >> k | u32::from(usa_b) << 6);
        p.ex(s, 1, m, 0);
        puntos.iter().for_each(|&v| p.ex(s, 2, m, flotante(v, 12)));
    }
    p.ex(s, 0, m, 2 | u32::from(usa_b) << 2);
    Ok(())
}

/// Coeficientes de la matriz con 13 bits de fracción, por filas, y sin
/// desplazamiento; los doce van de dos en dos.
pub fn coeficientes_matriz(m: &[i64; 9]) -> R<[u32; 6]> {
    let mut c = [0u32; 12];
    for (n, &v) in m.iter().enumerate() {
        // Con redondeo: 1.0 debe quedar exacto.
        let corto = v.saturating_add(1 << 18) >> 19;
        if !(-0x8000..=0x7fff).contains(&corto) {
            return Err(falla!("la matriz de color va de -4 a 4 y pide {:#x} (32 bits de fracción) en el lugar {}", v, n));
        }
        c[n / 3 * 4 + n % 3] = corto as u32 & 0xffff;
    }
    Ok(core::array::from_fn(|k| c[2 * k] | c[2 * k + 1] << 16))
}

/// La matriz de color de la tubería `i`, o ninguna. Va antes de la curva.
pub fn matriz(p: Puerto, i: usize, coeficientes: Option<&[u32; 6]>) {
    if doce::es(p) {
        return doce::matriz(p, i, coeficientes);
    }
    // La 4.1 la tiene en la mezcla y no en la tubería.
    let en_mezcla = p.g.propio(|x| x.matriz).filter(|_| p.g.version.0 == 4);
    let color = inst(COLOR_GAMUT, PASO_DPP, i);
    if let Some(c) = coeficientes {
        for (k, &v) in (0u32..).zip(c) {
            match en_mezcla {
                Some(s) => p.ex(s, 2 + k, i, v),
                None => p.e(inst(COLOR_GAMUT + 1 + k, PASO_DPP, i), v),
            }
        }
    }
    match en_mezcla {
        Some(s) => {
            p.ex(s, 0, i, 0);
            p.ex(s, 1, i, u32::from(coeficientes.is_some()));
        }
        None => p.e(color, u32::from(coeficientes.is_some())),
    }
}
