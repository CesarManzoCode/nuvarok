//! Lo que se lee de la energía: temperatura y ventilador. El firmware de la
//! placa sigue gobernando los relojes, los voltajes y el ventilador: cambiarlos
//! pide cargar el microcódigo del SMC y sus tablas, que este módulo no hace.

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

/// Southern Islands: en el BAR de registros.
const CG_THERMAL_STATUS_SI: u32 = 0x1c1;
const CG_MULT_THERMAL_STATUS_SI: u32 = 0x1c5;
/// Sea y Volcanic Islands y Polaris, por el SMC.
const IX_CG_MULT_THERMAL_STATUS: u32 = 0xc030_0014;
const IX_CG_TACH_STATUS: u32 = 0xc030_0074;
const IX_CG_CLKPIN_CNTL: u32 = 0xc050_01a0;
const IX_CG_CLKPIN_CNTL_2: u32 = 0xc050_01a4;
/// Las gráficas integradas.
const IX_TEMPERATURA_KAVERI: u32 = 0xc030_0e0c;
const IX_THM_TCON_CUR_TMP: u32 = 0xd820_0ca4;
const MUX_TCLK_A_XCLK: u32 = 1 << 8;
const XTALIN_DIVIDIDO: u32 = 1 << 1;

/// La temperatura del chip, en milésimas de grado.
pub fn temperatura(mmio: &Mmio, chip: Chip) -> Option<i32> {
    // Los bits 9 a 18: con el bit 9 del campo, fuera de rango por arriba.
    let ctf = |v: u32| {
        let t = v >> 9 & 0x3ff;
        if t & 0x200 != 0 { 255 } else { (t & 0x1ff) as i32 }
    };
    let octavos = |v: u32| (v / 8) as i32;
    let grados = match (chip.familia(), chip.integrada()) {
        (Familia::Si, _) => ctf(mmio.leer(CG_MULT_THERMAL_STATUS_SI)),
        (Familia::Ci, false) | (Familia::Vi, false) => ctf(mmio.leer_smc(IX_CG_MULT_THERMAL_STATUS)),
        (Familia::Ci, true) => {
            let v = mmio.leer_smc(IX_TEMPERATURA_KAVERI);
            if v == 0 || v == u32::MAX {
                return None;
            }
            octavos(v) - 49
        }
        (Familia::Vi, true) => {
            let v = mmio.leer_smc(IX_THM_TCON_CUR_TMP);
            if v == u32::MAX {
                return None;
            }
            // Con el bit 19, la escala empieza en -49 grados.
            octavos(v >> 21) - if v & 1 << 19 != 0 { 49 } else { 0 }
        }
    };
    Some(grados.saturating_mul(1000))
}

/// El ciclo de trabajo del ventilador de una tarjeta Southern Islands, de 0 a 100.
pub fn ciclo_del_ventilador(mmio: &Mmio, chip: Chip) -> Option<u32> {
    const CG_FDO_CTRL1_SI: u32 = 0x1d6;
    if chip.familia() != Familia::Si || chip.integrada() {
        return None;
    }
    let maximo = mmio.leer(CG_FDO_CTRL1_SI) & 0xff;
    let ciclo = mmio.leer(CG_THERMAL_STATUS_SI) >> 9 & 0xff;
    (maximo != 0).then(|| ciclo * 100 / maximo)
}

/// Las vueltas por minuto del ventilador de una tarjeta Sea o Volcanic Islands
/// o Polaris; `referencia_khz` es el cristal que declara el BIOS.
pub fn ventilador(mmio: &Mmio, chip: Chip, referencia_khz: u32) -> Option<u32> {
    if chip.familia() == Familia::Si || chip.integrada() {
        return None;
    }
    let periodo = mmio.leer_smc(IX_CG_TACH_STATUS);
    // Sin tacómetro o detenido, el período no avanza.
    if periodo == 0 || periodo == u32::MAX {
        return None;
    }
    let cristal_hz = if chip.familia() == Familia::Vi && mmio.leer_smc(IX_CG_CLKPIN_CNTL_2) & MUX_TCLK_A_XCLK != 0 {
        10_000_000
    } else if mmio.leer_smc(IX_CG_CLKPIN_CNTL) & XTALIN_DIVIDIDO != 0 {
        u64::from(referencia_khz) * 1000 / 4
    } else {
        u64::from(referencia_khz) * 1000
    };
    u32::try_from(60 * cristal_hz / u64::from(periodo)).ok()
}
