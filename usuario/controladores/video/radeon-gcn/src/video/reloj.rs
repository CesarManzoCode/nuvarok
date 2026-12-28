//! Los relojes de UVD y VCE. Southern Islands los saca de PLL propios (UPLL
//! por registros, VCEPLL por el índice del SMC); Sea y Volcanic Islands, de
//! divisores del reloj general que calcula el BIOS de video. Datos en `I-130`.

use alloc::format;

use controlador::fallo::Fallo;
use controlador::{Causa, espera};

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

/// Los relojes con que se trabaja, en decenas de kHz.
pub const VCLK: u32 = 53_300;
pub const DCLK: u32 = 40_000;
pub const ECLK: u32 = 40_000;

const UPLL_CNTL: u32 = 0x18d;
const UPLL_CNTL_2: u32 = 0x18e;
const UPLL_CNTL_3: u32 = 0x18f;
const UPLL_CNTL_4: u32 = 0x191;
const UPLL_CNTL_5: u32 = 0x192;
const UPLL_ESPECTRO: u32 = 0x194;

const VCEPLL_CNTL: u32 = 0xc003_0600;
const VCEPLL_CNTL_2: u32 = 0xc003_0601;
const VCEPLL_CNTL_3: u32 = 0xc003_0602;
const VCEPLL_CNTL_5: u32 = 0xc003_0604;
const VCEPLL_ESPECTRO: u32 = 0xc003_0606;

const PLL_RESET: u32 = 1 << 0;
const PLL_DORMIDO: u32 = 1 << 1;
const PLL_DESVIO: u32 = 1 << 2;
const PLL_PEDIDO: u32 = 1 << 3;
const PLL_MODO_VCO: u32 = 0x600;
const PLL_DIVISOR_REF: u32 = 0x003f_0000;
const PLL_ACUSES: u32 = 0xc000_0000;
const PLL_RESET_ANTI_MUX: u32 = 1 << 9;
const PLL_ESPECTRO_ACTIVO: u32 = 1;
const PLL_DIVISOR_FB: u32 = 0x01ff_ffff;
const PLL_DIVISORES_SALIDA: u32 = 0x0000_7f7f;
const UPLL_ISPARE9: u32 = 1 << 17;

const CG_DCLK_CNTL: u32 = 0xc050_009c;
const CG_DCLK_STATUS: u32 = 0xc050_00a0;
const CG_VCLK_CNTL: u32 = 0xc050_00a4;
const CG_VCLK_STATUS: u32 = 0xc050_00a8;
const CG_ECLK_CNTL: u32 = 0xc050_00ac;
const CG_ECLK_STATUS: u32 = 0xc050_00b0;
const GNB_CLK1_DFS_CNTL: u32 = 0xd822_00f0;
const GNB_CLK1_STATUS: u32 = 0xd822_010c;
const GNB_CLK2_DFS_CNTL: u32 = 0xd822_0110;
const GNB_CLK2_STATUS: u32 = 0xd822_012c;
const GNB_CLK3_DFS_CNTL: u32 = 0xd822_0130;
const GNB_CLK3_STATUS: u32 = 0xd822_014c;

/// Divisor de un reloj de CG y si manda el valor directo.
const DIVISOR: u32 = 0x7f;
const DIRECTO_ENCENDIDO: u32 = 0x100;
const ESTADO_CG: u32 = 1;
const ESTADO_GNB: u32 = 1 << 16;

/// Lo que se espera a un PLL o a un divisor.
const PLAZO_US: u64 = 1_000_000;

/// Da reloj a UVD.
pub fn encender_uvd(mmio: &Mmio, chip: Chip, ordenes: &mut Ordenes, referencia_khz: u32) -> Result<(), Fallo> {
    match chip.familia() {
        Familia::Si => pll_si(mmio, &Upll, referencia_khz, VCLK, DCLK),
        familia => {
            // Las integradas de Volcanic Islands usan los relojes del puente.
            let (vclk, dclk) = if familia == Familia::Vi && chip.integrada() {
                ((GNB_CLK2_DFS_CNTL, GNB_CLK2_STATUS, ESTADO_GNB), (GNB_CLK1_DFS_CNTL, GNB_CLK1_STATUS, ESTADO_GNB))
            } else {
                ((CG_VCLK_CNTL, CG_VCLK_STATUS, ESTADO_CG), (CG_DCLK_CNTL, CG_DCLK_STATUS, ESTADO_CG))
            };
            let quitar = if chip.integrada() && familia == Familia::Vi { DIVISOR } else { DIVISOR | DIRECTO_ENCENDIDO };
            for ((control, estado, listo), khz10, que) in [(vclk, VCLK, "VCLK"), (dclk, DCLK, "DCLK")] {
                let divisor = ordenes.divisor_de_motor(mmio, khz10)?;
                mmio.escribir_smc(control, (mmio.leer_smc(control) & !quitar) | divisor);
                esperar(mmio, que, estado, listo)?;
            }
            Ok(())
        }
    }
}

/// Da reloj a VCE.
pub fn encender_vce(mmio: &Mmio, chip: Chip, ordenes: &mut Ordenes, referencia_khz: u32) -> Result<(), Fallo> {
    match chip.familia() {
        Familia::Si => pll_si(mmio, &Vcepll, referencia_khz, ECLK, ECLK),
        familia => {
            let apu = familia == Familia::Vi && chip.integrada();
            let (control, estado, listo) = if apu {
                (GNB_CLK3_DFS_CNTL, GNB_CLK3_STATUS, ESTADO_GNB)
            } else {
                (CG_ECLK_CNTL, CG_ECLK_STATUS, ESTADO_CG)
            };
            let quitar = if apu { DIVISOR } else { DIVISOR | DIRECTO_ENCENDIDO };
            let divisor = ordenes.divisor_de_motor(mmio, ECLK)?;
            esperar(mmio, "ECLK", estado, listo)?;
            mmio.escribir_smc(control, (mmio.leer_smc(control) & !quitar) | divisor);
            esperar(mmio, "ECLK", estado, listo)
        }
    }
}

/// Deja los PLL de Southern Islands en desvío cuando no hay trabajo. En las
/// demás épocas el divisor se queda: el reloj se corta al parar el motor.
pub fn apagar(mmio: &Mmio, chip: Chip, uvd: bool) {
    if chip.familia() != Familia::Si {
        return;
    }
    if uvd {
        Upll.desviar(mmio);
    } else {
        Vcepll.desviar(mmio);
        Vcepll.cambiar(mmio, VCEPLL_CNTL, PLL_DORMIDO, PLL_DORMIDO);
    }
}

fn esperar(mmio: &Mmio, que: &str, estado: u32, listo: u32) -> Result<(), Fallo> {
    if espera::hasta(PLAZO_US, || mmio.leer_smc(estado) & listo != 0) {
        Ok(())
    } else {
        Err(Fallo::plazo(&format!("el reloj {que} no quedó estable (estado {:#x})", mmio.leer_smc(estado))))
    }
}

/// Un PLL de video de Southern Islands: cambia dónde están sus registros y el
/// selector de sus salidas.
trait Pll {
    const CONTROL: [u32; 5];
    const ESPECTRO: u32;
    const DESPERTAR: bool;
    /// Selector de las dos salidas: máscara, desvío y PLL.
    const SALIDAS: (u32, u32, u32);
    fn leer(&self, mmio: &Mmio, registro: u32) -> u32;
    fn escribir(&self, mmio: &Mmio, registro: u32, valor: u32);

    fn cambiar(&self, mmio: &Mmio, registro: u32, mascara: u32, valor: u32) {
        let antes = self.leer(mmio, registro);
        self.escribir(mmio, registro, (antes & !mascara) | (valor & mascara));
    }

    fn desviar(&self, mmio: &Mmio) {
        let (mascara, desvio, _) = Self::SALIDAS;
        self.cambiar(mmio, Self::CONTROL[1], mascara, desvio);
        self.cambiar(mmio, Self::CONTROL[0], PLL_DESVIO, PLL_DESVIO);
    }

    /// Pide al PLL que tome los divisores y espera el acuse.
    fn confirmar(&self, mmio: &Mmio) -> Result<(), Fallo> {
        let control = Self::CONTROL[0];
        self.cambiar(mmio, control, PLL_PEDIDO, 0);
        espera::pausa_us(10_000);
        self.cambiar(mmio, control, PLL_PEDIDO, PLL_PEDIDO);
        let listo = espera::hasta(PLAZO_US, || self.leer(mmio, control) & PLL_ACUSES == PLL_ACUSES);
        self.cambiar(mmio, control, PLL_PEDIDO, 0);
        if listo { Ok(()) } else { Err(Fallo::plazo("el PLL de video no acusó el cambio de reloj")) }
    }
}

struct Upll;
struct Vcepll;

impl Pll for Upll {
    const CONTROL: [u32; 5] = [UPLL_CNTL, UPLL_CNTL_2, UPLL_CNTL_3, UPLL_CNTL_4, UPLL_CNTL_5];
    const ESPECTRO: u32 = UPLL_ESPECTRO;
    const DESPERTAR: bool = false;
    const SALIDAS: (u32, u32, u32) = (0x3ff0_0000, (1 << 20) | (1 << 25), (2 << 20) | (2 << 25));
    fn leer(&self, mmio: &Mmio, registro: u32) -> u32 {
        mmio.leer(registro)
    }
    fn escribir(&self, mmio: &Mmio, registro: u32, valor: u32) {
        mmio.escribir(registro, valor);
    }
}

impl Pll for Vcepll {
    const CONTROL: [u32; 5] = [VCEPLL_CNTL, VCEPLL_CNTL_2, VCEPLL_CNTL_3, 0, VCEPLL_CNTL_5];
    const ESPECTRO: u32 = VCEPLL_ESPECTRO;
    const DESPERTAR: bool = true;
    const SALIDAS: (u32, u32, u32) = (0x3ff0_0000, (1 << 20) | (1 << 25), (16 << 20) | (16 << 25));
    fn leer(&self, mmio: &Mmio, registro: u32) -> u32 {
        mmio.leer_smc(registro)
    }
    fn escribir(&self, mmio: &Mmio, registro: u32, valor: u32) {
        mmio.escribir_smc(registro, valor);
    }
}

/// El mayor divisor de salida que no pasa del reloj pedido; por encima de 5
/// tiene que ser par.
fn divisor_de_salida(vco: u32, pedido: u32) -> u32 {
    let mut divisor = vco.checked_div(pedido).unwrap_or(0);
    if divisor == 0 || vco / divisor > pedido {
        divisor = divisor.saturating_add(1);
    }
    if divisor > 5 && divisor % 2 == 1 {
        divisor = divisor.saturating_add(1);
    }
    divisor
}

/// Los divisores (realimentación, salida A, salida B) que más se acercan sin
/// pasarse, con el VCO entre 1,25 y 2,5 GHz. Relojes en decenas de kHz.
fn divisores(referencia: u32, a: u32, b: u32) -> Option<(u32, u32, u32)> {
    let mut mejor: Option<(u32, u32, u32, u32)> = None;
    let mut vco = 125_000u32.max(a).max(b);
    while vco <= 250_000 {
        let fb = u64::from(vco).saturating_mul(16_384).checked_div(u64::from(referencia))?;
        if fb > u64::from(PLL_DIVISOR_FB) {
            break;
        }
        let (da, db) = (divisor_de_salida(vco, a), divisor_de_salida(vco, b));
        if da > 128 || db > 128 {
            break;
        }
        let falta = a.saturating_sub(vco / da).saturating_add(b.saturating_sub(vco / db));
        if mejor.is_none_or(|m| falta < m.3) {
            mejor = Some((fb as u32, da, db, falta));
            if falta == 0 {
                break;
            }
        }
        vco = vco.saturating_add(100);
    }
    mejor.map(|(fb, da, db, _)| (fb, da, db))
}

fn pll_si<P: Pll>(mmio: &Mmio, pll: &P, referencia_khz: u32, a: u32, b: u32) -> Result<(), Fallo> {
    let Some((fb, da, db)) = divisores(referencia_khz / 10, a, b) else {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            format!("no hay divisores del PLL de video para {a}0 y {b}0 kHz con referencia de {referencia_khz} kHz"),
        ));
    };
    let [c1, c2, c3, c4, c5] = P::CONTROL;
    let (mascara_salidas, _, por_pll) = P::SALIDAS;
    pll.desviar(mmio);
    pll.cambiar(mmio, c5, PLL_RESET_ANTI_MUX, 0);
    pll.cambiar(mmio, c1, PLL_MODO_VCO, PLL_MODO_VCO);
    // El VCEPLL hay que dormirlo y despertarlo antes de cambiarlo.
    if P::DESPERTAR {
        pll.cambiar(mmio, c1, PLL_DORMIDO, PLL_DORMIDO);
    }
    pll.cambiar(mmio, c1, PLL_DORMIDO, 0);
    pll.cambiar(mmio, c1, PLL_RESET, 0);
    espera::pausa_us(1_000);
    pll.confirmar(mmio)?;
    pll.cambiar(mmio, c1, PLL_RESET, PLL_RESET);
    pll.cambiar(mmio, P::ESPECTRO, PLL_ESPECTRO_ACTIVO, 0);
    pll.cambiar(mmio, c3, PLL_DIVISOR_FB, fb);
    pll.cambiar(mmio, c1, PLL_DIVISOR_REF, 0);
    // Solo el UPLL tiene el ajuste del VCO alto.
    if c4 != 0 {
        pll.cambiar(mmio, c4, UPLL_ISPARE9, if fb < 307_200 { 0 } else { UPLL_ISPARE9 });
    }
    pll.cambiar(mmio, c2, PLL_DIVISORES_SALIDA, da | (db << 8));
    espera::pausa_us(15_000);
    pll.cambiar(mmio, c1, PLL_RESET, 0);
    espera::pausa_us(15_000);
    pll.cambiar(mmio, c1, PLL_DESVIO, 0);
    pll.confirmar(mmio)?;
    pll.cambiar(mmio, c2, mascara_salidas, por_pll);
    espera::pausa_us(100_000);
    Ok(())
}
