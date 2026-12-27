//! Cada subsistema del IPU7 reparte la traducción entre varias unidades, y cada
//! una trae sus bloques, sus planos y sus cachés. Las tablas de páginas son las
//! mismas que en el IPU6 (`crate::mmu`).

use controlador::pci::Registros;
use controlador::{Fallo, espera};

const INVALIDAR: usize = 0x00;
const INVALIDAR_ALTO: usize = 0x04;
const TABLA: usize = 0x08;
const INFO: usize = 0x0c;
const RECARGA: usize = 0x10;
const COLAPSO: usize = 0x18;
const ARBITRAJE: usize = 0x20;
const INVALIDANDO: usize = 0x24;
const MASCARA_IRQ: usize = 0x2c;
const ENCENDER_IRQ: usize = 0x30;
const ZLX_GRUPOS: usize = 0x00;
const ZLX_ACTIVO: usize = 0x20;
const ZLX_CONF: usize = 0x24;

pub struct Unidad {
    pub base: usize,
    pub zlx: usize,
    pub uao: usize,
    pub info: u32,
    pub recarga: u32,
    pub colapso: u32,
    pub arbitraje: u32,
    pub registro_l1: usize,
    pub registro_l2: usize,
    pub l1: &'static [u32],
    pub l2: &'static [u32],
    pub planos_uao: &'static [u32],
    pub zlx_grupos: &'static [u32],
    pub zlx_conf: &'static [u32],
    pub zlx_activo: &'static [u32],
}

/// Escribe en `base + paso·i` los valores que no sean cero.
fn no_nulos(regs: &Registros, base: usize, paso: usize, valores: &[u32]) {
    for (i, v) in valores.iter().enumerate().filter(|(_, v)| **v != 0) {
        regs.escribir32(base + paso * i, *v);
    }
}

/// Pone las unidades tras encender el subsistema; `raiz` es el marco de la
/// tabla de primer nivel.
pub fn encender(regs: &Registros, unidades: &[Unidad], raiz: u32) {
    for u in unidades {
        regs.escribir32(u.base + TABLA, raiz);
        regs.escribir32(u.base + INFO, u.info);
        regs.escribir32(u.base + RECARGA, u.recarga);
        regs.escribir32(u.base + COLAPSO, u.colapso);
        if u.arbitraje != 0 {
            regs.escribir32(u.base + ARBITRAJE, u.arbitraje);
        }
        regs.escribir32(u.base + MASCARA_IRQ, 0x3ff);
        regs.escribir32(u.base + ENCENDER_IRQ, 0x3ff);
        for (i, v) in u.l1.iter().enumerate() {
            regs.escribir32(u.base + u.registro_l1 + 4 * i, *v);
        }
        for (i, v) in u.l2.iter().enumerate() {
            regs.escribir32(u.base + u.registro_l2 + 4 * i, *v);
        }
        no_nulos(regs, u.uao, 4, u.planos_uao);
    }
    for u in unidades {
        no_nulos(regs, u.zlx + ZLX_GRUPOS, 4, u.zlx_grupos);
        no_nulos(regs, u.zlx + ZLX_CONF, 8, u.zlx_conf);
        no_nulos(regs, u.zlx + ZLX_ACTIVO, 8, u.zlx_activo);
    }
}

pub fn invalidar(regs: &Registros, unidades: &[Unidad]) -> Result<(), Fallo> {
    for u in unidades {
        regs.escribir32(u.base + INVALIDAR, u32::MAX);
        if u.l2.len() > 32 {
            regs.escribir32(u.base + INVALIDAR_ALTO, u32::MAX);
        }
        espera::exigir("que la MMU del IPU7 olvide sus traducciones", 2_000, || regs.leer32(u.base + INVALIDANDO) & 1 == 0)?;
    }
    Ok(())
}
