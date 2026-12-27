//! El reloj de la tarjeta: el PLL del lector y su divisor.

use alloc::format;

use controlador::Fallo;
use controlador::espera;

use crate::chip::{Fin, Lote, Puente};
use crate::modelos::Modelo;
use crate::registros::*;

/// Hasta esta frecuencia la tarjeta se está identificando.
const HZ_DE_INICIO: u32 = 1_000_000;
/// Lo que da el PLL a 30 o 60 MHz pasado por el divisor de 128 o 256.
const HZ_DE_INICIO_REAL: u32 = 234_375;

/// Cuánto se ensancha el espectro del PLL.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ensanche {
    /// 2 MHz.
    Dos,
    /// 1 MHz.
    Uno,
    /// 500 kHz.
    Medio,
}

/// Cómo se genera el reloj en cada temporización.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ritmo {
    pub ensanche: Ensanche,
    /// El PLL al doble de la frecuencia de la tarjeta.
    pub doble: bool,
    /// Relojes de envío y muestreo con fase ajustable (UHS rápido).
    pub fases: bool,
}

impl Ritmo {
    pub const ANTIGUO: Ritmo = Ritmo { ensanche: Ensanche::Medio, doble: true, fases: false };
    pub const MEDIO: Ritmo = Ritmo { ensanche: Ensanche::Uno, doble: true, fases: false };
    pub const RAPIDO: Ritmo = Ritmo { ensanche: Ensanche::Dos, doble: false, fases: true };
}

/// Divisor N del RTL8411 para una frecuencia, y al revés.
fn n_8411(mhz: u32) -> u32 {
    (mhz * 4 / 5).saturating_sub(2)
}

fn mhz_8411(n: u32) -> u32 {
    (n + 2) * 5 / 4
}

/// Lo que se escribe en el PLL.
struct Programa {
    n: u8,
    divisor: u8,
    mcu: u8,
    ensanche: u8,
}

fn calcular(modelo: Modelo, mhz: u32, ritmo: Ritmo) -> Option<Programa> {
    // N mínimo que el PLL admite; por debajo se sube y se divide.
    const N_MINIMO: u32 = 80;
    let nuevo = modelo.pll_nuevo();
    let (mut n, minimo) = if nuevo {
        if mhz <= 4 || mhz > 400 {
            return None;
        }
        (mhz - 4, N_MINIMO - 4)
    } else {
        let n = if modelo.es_8411() { n_8411(mhz) } else { mhz.saturating_sub(2) };
        if mhz <= 2 || n > 208 {
            return None;
        }
        (n, N_MINIMO)
    };
    let mcu = (125 / mhz + 3).min(15) as u8;
    // 1, 2, 3 y 4 dividen por 1, 2, 4 y 8.
    let mut divisor = 1u8;
    while n < minimo && divisor < 4 {
        n = if nuevo {
            (n + 4) * 2 - 4
        } else if modelo.es_8411() {
            n_8411(mhz_8411(n) * 2)
        } else {
            (n + 2) * 2 - 2
        };
        divisor += 1;
    }
    if nuevo {
        n = (n / 2).checked_sub(1)?;
    }
    let mut ensanche: u8 = match (nuevo, ritmo.ensanche) {
        (false, Ensanche::Dos) => SSC_DEPTH_2M,
        (false, Ensanche::Uno) => SSC_DEPTH_1M,
        (false, Ensanche::Medio) => SSC_DEPTH_500K,
        // El RTS5228 y el RTS5264 numeran igual que el RTS5261.
        (true, Ensanche::Dos) => RTS5261_SSC_DEPTH_2M,
        (true, Ensanche::Uno) => RTS5261_SSC_DEPTH_1M,
        (true, Ensanche::Medio) => RTS5261_SSC_DEPTH_512K,
    };
    if ritmo.doble && ensanche > 1 {
        ensanche -= 1;
    }
    if divisor > 1 {
        // El primer valor es el más ancho (4M u 8M según el modelo).
        ensanche = if ensanche > divisor - 1 { ensanche - (divisor - 1) } else { 1 };
    }
    Some(Programa { n: u8::try_from(n).ok()?, divisor, mcu, ensanche })
}

impl Puente {
    /// Pone el reloj de la tarjeta en `hz` como mucho. `pll` es la frecuencia a
    /// la que quedó el PLL (MHz), para no reprogramarlo sin necesidad. Devuelve
    /// el reloj que ve la tarjeta.
    pub fn cambiar_reloj(&mut self, hz: u32, ritmo: Ritmo, pll: &mut u32) -> Result<u32, Fallo> {
        let de_inicio = hz <= HZ_DE_INICIO;
        let (divisor_sd, frecuencia) = if de_inicio {
            if self.modelo == Modelo::R5261 && self.version > 2 {
                (SD_CLK_DIVIDE_256, 60_000_000)
            } else {
                (SD_CLK_DIVIDE_128, 30_000_000)
            }
        } else {
            (SD_CLK_DIVIDE_0, hz)
        };
        self.poner(SD_CFG1, SD_CLK_DIVIDE_MASK, divisor_sd);
        let mhz_tarjeta = frecuencia / 1_000_000;
        let mhz = if !de_inicio && ritmo.doble { mhz_tarjeta.saturating_mul(2) } else { mhz_tarjeta };
        let real = if de_inicio { HZ_DE_INICIO_REAL } else { mhz_tarjeta * 1_000_000 };
        if mhz == *pll {
            self.comprobar("el reloj")?;
            return Ok(real);
        }
        let programa = calcular(self.modelo, mhz, ritmo)
            .ok_or_else(|| Fallo::protocolo(format!("el PLL del lector no da {} MHz", mhz)))?;

        let mut l = Lote::default();
        l.escribir(CLK_CTL, CHANGE_CLK, CHANGE_CLK);
        l.escribir(CLK_DIV, 0xFF, (programa.divisor << 4) | programa.mcu);
        l.escribir(SSC_CTL1, SSC_RSTB, 0);
        l.escribir(SSC_CTL2, SSC_DEPTH_MASK, programa.ensanche);
        l.escribir(SSC_DIV_N_0, 0xFF, programa.n);
        match self.modelo {
            Modelo::R5264 if self.version == 0 => {
                l.escribir(SSC_CTL1, SSC_RSTB, 0);
                l.escribir(RTS5264_CARD_CLK_SRC2, RTS5264_REG_BIG_KVCO_A, 0);
            }
            Modelo::R5264 => {
                l.escribir(SSC_CTL1, SSC_RSTB, SSC_RSTB);
                l.escribir(RTS5264_SYS_DUMMY_1, RTS5264_REG_BIG_KVCO, 0);
            }
            _ => l.escribir(SSC_CTL1, SSC_RSTB, SSC_RSTB),
        }
        if ritmo.fases {
            let relojes: &[u16] =
                if self.modelo.pll_nuevo() { &[SD_VPCLK0_CTL, SD_VPCLK1_CTL] } else { &[SD_VPCLK0_CTL] };
            for &r in relojes {
                l.escribir(r, PHASE_NOT_RESET, 0);
            }
            for &r in relojes {
                l.escribir(r, PHASE_NOT_RESET, PHASE_NOT_RESET);
            }
        }
        *pll = 0;
        match self.mandar(&l, 2000) {
            Fin::Bien => {}
            fin => return Err(Fallo::protocolo(format!("el PLL del lector no tomó {} MHz: {:?}", mhz, fin))),
        }
        // Que el PLL se asiente.
        espera::pausa_us(130);
        self.poner(CLK_CTL, CHANGE_CLK, 0);
        self.comprobar("el reloj")?;
        *pll = mhz;
        Ok(real)
    }
}
