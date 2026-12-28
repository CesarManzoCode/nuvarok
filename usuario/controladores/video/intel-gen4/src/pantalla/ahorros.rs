//! La compresión de la imagen (FBC) y el autorrefresco del panel (PSR) que el
//! firmware pudo dejar encendidos: se apagan al tomar la gráfica.
//!
//! El firmware los deja preparados para su imagen. El autorrefresco se vuelve a
//! encender después (`psr`). La compresión no: antes de gen 9 solo sirve con
//! superficies en mosaico X y con las escrituras del procesador pasando por la
//! apertura con un registro de valla, y las de aquí son lineales y se escriben
//! en la memoria del sistema.

use crate::chip::{Arquitectura, Chip, Plataforma};
use crate::mmio::Mmio;

const ACTIVO: u32 = 1 << 31;
/// Gen 4 y G45.
const FBC_GEN4: usize = 0x3208;
/// Desde Ironlake.
const FBC_ILK: usize = 0x4_3208;
const PSR_HSW: usize = 0x6_4800;
/// Broadwell lo tiene por transcodificador: el del eDP.
const PSR_BDW: usize = 0x6_f800;

pub fn apagar(chip: &Chip, regs: &Mmio) {
    let mut quitar = |reg: usize| {
        let v = regs.leer(reg);
        if v & ACTIVO != 0 && v != !0 {
            regs.escribir(reg, v & !ACTIVO);
            regs.asentar(reg);
        }
    };
    if !chip.atom() {
        quitar(if chip.arquitectura() == Arquitectura::Gmch { FBC_GEN4 } else { FBC_ILK });
    }
    match chip.plataforma {
        Plataforma::Haswell => quitar(PSR_HSW),
        Plataforma::Broadwell => quitar(PSR_BDW),
        _ => {}
    }
}
