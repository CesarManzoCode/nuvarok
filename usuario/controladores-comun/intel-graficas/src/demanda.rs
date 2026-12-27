//! Desde Meteor Lake la pantalla le dice al controlador de energía cuánto va a
//! pedir (PM demand): con eso elige el punto de trabajo de la memoria. Se pide
//! el ancho de banda y el voltaje máximos: cuesta energía, nunca imagen.

use controlador::fallo::Fallo;

use crate::chip::Chip;
use crate::mmio::Mmio;

const PEDIDO: u32 = 0x45230;
const PEDIR: u32 = 1 << 31;
const EN_CURSO: u32 = 0x46440;
const EN_CURSO_BIT: u32 = 1 << 26;

/// Lo encendido, en las cuentas que pide el controlador de energía.
pub struct Uso {
    pub tuberias: u32,
    pub porciones_dbuf: u32,
    pub puertos: u32,
    /// El reloj de puerto más alto, en MHz.
    pub ddi_mhz: u32,
    pub cdclk_mhz: u32,
}

pub fn pedir(m: &Mmio, chip: &Chip, u: &Uso) -> Result<(), Fallo> {
    if chip.pantalla < 14 {
        return Ok(());
    }
    m.esperar("el pedido de recursos anterior no terminó", PEDIDO + 4, PEDIR, 0, 10_000)?;
    m.esperar("el pedido de recursos anterior sigue en curso", EN_CURSO, EN_CURSO_BIT, 0, 10_000)?;
    let (antes1, antes2) = (m.leer(PEDIDO), m.leer(PEDIDO + 4));
    // Banda (31:16), voltaje (14:12), puertos (2:0).
    let mut uno = 0xffff << 16 | 3 << 12 | u.puertos.min(7);
    if chip.pantalla >= 30 {
        uno |= u.tuberias.min(4) << 4;
    } else {
        uno |= u.tuberias.min(3) << 6 | u.porciones_dbuf.min(3) << 4;
    }
    // CDCLK (30:20), reloj de puerto (18:8), escaladores (6:4) y PLL (2:0).
    let cdclk = if u.cdclk_mhz == 0 { (antes2 >> 20) & 0x7ff } else { u.cdclk_mhz.min(0x7ff) };
    let mut dos = cdclk << 20 | u.ddi_mhz.min(0x7ff) << 8 | (u.puertos + 1).min(7);
    if chip.pantalla < 30 {
        dos |= 7 << 4;
    }
    let (mascara1, mascara2): (u32, u32) = (0xffff_70f7, if chip.pantalla >= 30 { 0x7ff7_ff07 } else { 0x7ff7_ff77 });
    let (uno, dos) = (antes1 & !mascara1 | uno & mascara1, antes2 & !mascara2 | dos & mascara2);
    if uno == antes1 && dos == antes2 {
        return Ok(());
    }
    m.escribir(PEDIDO, uno);
    m.escribir(PEDIDO + 4, dos);
    m.escribir(PEDIDO + 4, dos | PEDIR);
    m.esperar("el controlador de energía no atendió el pedido de la pantalla", PEDIDO + 4, PEDIR, 0, 10_000).map(|_| ())
}
