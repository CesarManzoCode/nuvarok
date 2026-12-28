//! Registros que cambian de lugar entre generaciones: un nombre, cinco lugares.

use super::perfil::Gen;
use crate::gpu::registros::Reg;
use crate::interfaz::{Bloque, R, Registros};

/// Lugar de un registro en cada generación, en el orden de `Gen`: segmento
/// (bits 24 a 30) y desplazamiento; el bit 31, que es del bloque SDMA propio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rg(pub [u32; 5]);

/// En esa generación no existe.
pub const AUSENTE: u32 = u32::MAX;
/// Un segmento que ninguna tabla tiene: el acceso queda anotado como falta.
const SEGMENTO_AUSENTE: usize = 15;

impl Rg {
    pub const fn en(self, g: Gen) -> Reg {
        let v = self.0[g as usize];
        if v == AUSENTE {
            return Reg(Bloque::Gc, SEGMENTO_AUSENTE, 0);
        }
        desempacar(v)
    }

    pub const fn existe(self, g: Gen) -> bool {
        self.0[g as usize] != AUSENTE
    }
}

pub const fn desempacar(v: u32) -> Reg {
    let bloque = if v >> 31 == 1 { Bloque::Sdma0 } else { Bloque::Gc };
    Reg(bloque, (v >> 24 & 0x7f) as usize, v & 0xff_ffff)
}

/// Los registros de una gráfica vistos con los nombres de `tablas`.
#[derive(Clone, Copy)]
pub struct Acceso<'a> {
    pub regs: &'a dyn Registros,
    pub gen_: Gen,
}

impl Acceso<'_> {
    pub fn leer(&self, r: Rg) -> u32 {
        r.en(self.gen_).leer(self.regs)
    }

    pub fn escribir(&self, r: Rg, valor: u32) {
        r.en(self.gen_).escribir(self.regs, valor);
    }

    pub fn cambiar(&self, r: Rg, mascara: u32, valor: u32) {
        r.en(self.gen_).cambiar(self.regs, mascara, valor);
    }

    pub fn esperar(&self, que: &str, r: Rg, mascara: u32, valor: u32, plazo_us: u64) -> R<u32> {
        r.en(self.gen_).esperar(self.regs, que, mascara, valor, plazo_us)
    }

    /// La parte baja y la alta de una dirección.
    pub fn par(&self, baja: Rg, alta: Rg, valor: u64) {
        self.escribir(baja, valor as u32);
        self.escribir(alta, (valor >> 32) as u32);
    }

    pub fn pausa_us(&self, us: u64) {
        self.regs.pausa_us(us);
    }
}
