//! La curva de salida, aplicada después de mezclar los planos.

use alloc::vec::Vec;

use super::calculo::{flotante, puntos_curva, PUNTOS_CURVA, REGION_INICIAL};
use super::registros::*;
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

    let colores = [puntos_curva(&c.rojo), puntos_curva(&c.verde), puntos_curva(&c.azul)];
    // Los registros van azul, verde, rojo.
    for (k, puntos) in colores.iter().rev().enumerate() {
        let k = k as u32;
        p.e(r(k), flotante(1 << (32 - REGION_INICIAL), 12));
        // Antes de la primera región, una recta desde el cero.
        p.e(r(3 + k), flotante(puntos[0] << REGION_INICIAL, 12));
        // Después del 1 se queda en el último valor.
        p.e(r(6 + 2 * k), flotante(1 << 32, 10));
        p.e(r(7 + 2 * k), flotante(puntos[PUNTOS_CURVA - 1], 10) << 16);
    }
    for par in 0..17u32 {
        let region = |n: u32| match n {
            0..=11 => n * 16 | 4 << 12,
            12 => 192 | 1 << 12,
            _ => 0,
        };
        p.e(r(12 + par), region(2 * par) | region(2 * par + 1) << 16);
    }

    p.e(o(OGAM_INDICE), 0);
    for n in 0..PUNTOS_CURVA {
        let siguiente = (n + 1).min(PUNTOS_CURVA - 1);
        for puntos in &colores {
            p.e(o(OGAM_DATO), flotante(puntos[n], 12));
        }
        for puntos in &colores {
            let (a, b) = (puntos[n], puntos[siguiente]);
            // El bit 18 es el signo: una curva puede bajar.
            p.e(o(OGAM_DATO), flotante(a.abs_diff(b), 12) | u32::from(b < a) << 18);
        }
    }
    p.e(o(OGAM_MODO), if usa_b { 2 } else { 1 });
    Ok(())
}
