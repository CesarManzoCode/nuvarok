//! Skylake, Kaby Lake, Coffee Lake y Comet Lake: los cuatro DPLL, la tabla de
//! niveles de cada puerto DDI y el refuerzo de corriente (I-090).

use alloc::format;

use controlador::espera;
use controlador::fallo::Fallo;
use intel_graficas::{Mmio, Plataforma, indice_nivel};
use pantalla::enlace::{Ajuste, Limites};

use crate::tablas::*;

const DPLL_CTRL1: u32 = 0x6_c058;
const DPLL_CTRL2: u32 = 0x6_c05c;
const DPLL_STATUS: u32 = 0x6_c060;
/// `LCPLL1_CTL`, `LCPLL2_CTL`, `WRPLL_CTL1` y `WRPLL_CTL2`: DPLL 0 a 3.
const DPLL_CTL: [u32; 4] = [0x4_6010, 0x4_6014, 0x4_6040, 0x4_6060];
const ENCENDIDO: u32 = 1 << 31;
const DDI_TABLA: u32 = 0x6_4e00;
const TX_BMU: u32 = 0x6_c00c;

/// Qué tabla de niveles lleva el chip.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Variante {
    /// H y S.
    Escritorio,
    /// U (ULT).
    U,
    /// Y (ULX).
    Y,
}

pub struct Skl {
    /// Kaby, Coffee y Comet Lake usan otras tablas de DisplayPort que Skylake.
    pub kbl: bool,
    pub variante: Variante,
}

impl Skl {
    fn tabla_dp(&self) -> &'static [Ddi] {
        match (self.kbl, self.variante) {
            (false, Variante::Escritorio) => SKL_TRANS_DP,
            (false, Variante::U) => SKL_U_TRANS_DP,
            (false, Variante::Y) => SKL_Y_TRANS_DP,
            (true, Variante::Escritorio) => KBL_TRANS_DP,
            (true, Variante::U) => KBL_U_TRANS_DP,
            (true, Variante::Y) => KBL_Y_TRANS_DP,
        }
    }

    fn refuerzo(m: &Mmio, puerto: u8, nivel: u32) {
        let p = u32::from(puerto);
        let quitar = 7 << (8 + 3 * p) | 1 << (23 + p);
        let poner = if nivel == 0 { 1 << (23 + p) } else { nivel << (8 + 3 * p) };
        m.cambiar(TX_BMU, quitar, poner);
    }

    fn entrada(m: &Mmio, puerto: u8, i: u32, t: Ddi) {
        let r = DDI_TABLA + u32::from(puerto) * 0x60 + i * 8;
        m.escribir(r, t.0);
        m.escribir(r + 4, t.1);
    }

    /// El DPLL (0 a 3) que alimenta hoy al puerto, si su reloj no está cortado.
    fn pll_de(m: &Mmio, puerto: u8) -> Option<u32> {
        let v = m.leer(DPLL_CTRL2);
        let p = u32::from(puerto);
        (v & 1 << (p + 15) == 0 && v & 1 << (p * 3) != 0).then_some(v >> (p * 3 + 1) & 3)
    }

    fn en_uso(m: &Mmio, pll: u32, salvo: u8) -> bool {
        (0..5).any(|p| p != salvo && Self::pll_de(m, p) == Some(pll))
    }

    /// Uno de los DPLL 1 a 3 sin otro puerto.
    fn libre(m: &Mmio, puerto: u8) -> Result<u32, Fallo> {
        if let Some(actual) = Self::pll_de(m, puerto)
            && actual != 0
            && !Self::en_uso(m, actual, puerto)
        {
            return Ok(actual);
        }
        (1..4).find(|&p| !Self::en_uso(m, p, puerto)).ok_or_else(|| Fallo::no_soportado("otro reloj de puerto: los tres DPLL están en uso"))
    }

    fn conectar(m: &Mmio, puerto: u8, pll: u32) {
        let p = u32::from(puerto);
        let quitar = 1 << (p + 15) | 3 << (p * 3 + 1);
        m.cambiar(DPLL_CTRL2, quitar, pll << (p * 3 + 1) | 1 << (p * 3));
        m.asentar(DPLL_CTRL2);
    }

    fn apagar_pll(m: &Mmio, pll: u32) {
        if pll != 0 {
            m.cambiar(DPLL_CTL[pll.min(3) as usize], ENCENDIDO, 0);
            m.asentar(DPLL_CTL[pll.min(3) as usize]);
        }
    }

    /// Programa un DPLL de 1 a 3 con su campo de `DPLL_CTRL1` y, en HDMI, sus
    /// divisores.
    fn programar(m: &Mmio, pll: u32, ctrl1: u32, divisores: Option<(u32, u32)>) -> Result<(), Fallo> {
        let corrimiento = pll * 6;
        Self::apagar_pll(m, pll);
        m.cambiar(DPLL_CTRL1, 0x3f << corrimiento, ctrl1 << corrimiento);
        m.asentar(DPLL_CTRL1);
        if let Some((cfgcr1, cfgcr2)) = divisores {
            let r = 0x6_c040 + (pll - 1) * 8;
            m.escribir(r, cfgcr1);
            m.escribir(r + 4, cfgcr2);
            m.asentar(r + 4);
        }
        m.cambiar(DPLL_CTL[pll.min(3) as usize], 0, ENCENDIDO);
        m.esperar("el DPLL no enganchó", DPLL_STATUS, 1 << (pll * 8), 1 << (pll * 8), 5_000).map(|_| ())
    }

    /// `CFGCR1` y `CFGCR2` para una señal TMDS de `khz` (cristal de 24 MHz): el
    /// divisor que deje al DCO más cerca de su frecuencia central.
    fn wrpll(khz: u32) -> Result<(u32, u32), Fallo> {
        const PARES: [u64; 36] = [
            4, 6, 8, 10, 12, 14, 16, 18, 20, 24, 28, 30, 32, 36, 40, 42, 44, 48, 52, 54, 56, 60, 64, 66, 68, 70, 72, 76, 78, 80, 84, 88, 90, 92, 96, 98,
        ];
        const IMPARES: [u64; 7] = [3, 5, 7, 9, 15, 21, 35];
        const CENTRALES: [u64; 3] = [8_400_000_000, 9_000_000_000, 9_600_000_000];
        let afe = u64::from(khz) * 1000 * 5;
        let mejor = |lista: &[u64]| {
            let mut elegido: Option<(u64, u64, u64, u64)> = None;
            for central in CENTRALES {
                for &p in lista {
                    let dco = p * afe;
                    // En diezmilésimas: hasta +1 % o -6 %.
                    let desvio = 10_000 * dco.abs_diff(central) / central;
                    let tope = if dco >= central { 100 } else { 600 };
                    if desvio < tope && elegido.is_none_or(|e| desvio < e.0) {
                        elegido = Some((desvio, central, dco, p));
                    }
                }
            }
            elegido
        };
        let (_, central, dco, p) = mejor(&PARES)
            .or_else(|| mejor(&IMPARES))
            .ok_or_else(|| Fallo::no_soportado(&format!("{khz} kHz: el DPLL no llega")))?;
        let (p0, p1, p2) = if p % 2 == 0 {
            let medio = p / 2;
            if matches!(medio, 1 | 2 | 3 | 5) {
                (2, 1, medio)
            } else if medio % 2 == 0 {
                (2, medio / 2, 2)
            } else if medio % 3 == 0 {
                (3, medio / 3, 2)
            } else {
                (7, medio / 7, 2)
            }
        } else {
            match p {
                3 | 9 => (3, 1, p / 3),
                5 | 7 => (p, 1, 1),
                15 => (3, 1, 5),
                21 => (7, 1, 3),
                _ => (7, 1, 5),
            }
        };
        let pdiv: u64 = match p0 {
            1 => 0,
            2 => 1,
            3 => 2,
            _ => 4,
        };
        let kdiv: u64 = match p2 {
            5 => 0,
            2 => 1,
            3 => 2,
            _ => 3,
        };
        let frecuencia = match central {
            9_600_000_000 => 0,
            9_000_000_000 => 1,
            _ => 3,
        };
        let entero = dco / 24_000_000;
        let fraccion = (dco / 24).saturating_sub(entero * 1_000_000) * 0x8000 / 1_000_000;
        let cfgcr1 = 1u64 << 31 | fraccion << 9 | entero;
        let cfgcr2 = p1 << 8 | u64::from(p1 != 1) << 7 | kdiv << 5 | pdiv << 2 | frecuencia;
        Ok((cfgcr1 as u32, cfgcr2 as u32))
    }
}

impl Plataforma for Skl {
    fn cambia_reloj(&self, puerto: u8) -> bool {
        puerto <= 4
    }

    fn reloj_tmds(&mut self, m: &Mmio, puerto: u8, khz: u32) -> Result<(), Fallo> {
        if puerto == 0 {
            return Err(Fallo::no_soportado("HDMI por el puerto A"));
        }
        let divisores = Self::wrpll(khz)?;
        let pll = Self::libre(m, puerto)?;
        // `OVERRIDE` y `HDMI_MODE`.
        Self::programar(m, pll, 1 | 1 << 5, Some(divisores))?;
        Self::conectar(m, puerto, pll);
        Ok(())
    }

    fn niveles_tmds(&mut self, m: &Mmio, puerto: u8, _khz: u32) -> Result<(), Fallo> {
        let tabla = if self.variante == Variante::Y { SKL_Y_TRANS_HDMI } else { SKL_TRANS_HDMI };
        // La novena es la de fábrica; la ranura 9 del puerto es la de HDMI.
        let t = *tabla.get(8).ok_or_else(|| Fallo::protocolo("tabla de niveles corta"))?;
        Self::entrada(m, puerto, 9, t);
        Self::refuerzo(m, puerto, u32::from(t.2));
        // «Display WA #1143»: forzar y soltar el entrenamiento del puerto.
        let (reg, bits): (u32, u32) = match puerto {
            1 => (0x4_20c0, 3 << 18),
            2 => (0x4_20c4, 3 << 18),
            3 => (0x4_20c8, 3 << 18),
            4 => (0x4_20c0, 3 << 16),
            _ => return Ok(()),
        };
        m.cambiar(reg, 0, bits);
        m.asentar(reg);
        espera::pausa_us(1);
        m.cambiar(reg, bits, 0);
        Ok(())
    }

    fn reloj_dp(&mut self, m: &Mmio, puerto: u8, simbolo_khz: u32) -> Result<(), Fallo> {
        let codigo: u32 = match simbolo_khz {
            540_000 => 0,
            270_000 => 1,
            162_000 => 2,
            324_000 => 3,
            216_000 => 4,
            432_000 => 5,
            _ => return Err(Fallo::no_soportado(&format!("un enlace a {simbolo_khz} kHz"))),
        };
        if puerto == 0 {
            // El panel va por el DPLL0, que también mueve el reloj de la
            // pantalla (CDCLK): solo se usa a la velocidad que ya tiene.
            let actual = m.leer(DPLL_CTRL1) >> 1 & 7;
            if actual != codigo || m.leer(DPLL_CTL[0]) & ENCENDIDO == 0 {
                return Err(Fallo::no_soportado(&format!("el panel a {simbolo_khz} kHz: comparte el DPLL0 con el reloj de la pantalla")));
            }
            Self::conectar(m, puerto, 0);
            return Ok(());
        }
        let pll = Self::libre(m, puerto)?;
        Self::programar(m, pll, 1 | codigo << 1, None)?;
        Self::conectar(m, puerto, pll);
        Ok(())
    }

    fn niveles_dp(&mut self, m: &Mmio, puerto: u8, _simbolo_khz: u32, ajustes: &[Ajuste]) -> Result<(), Fallo> {
        let tabla = self.tabla_dp();
        for (i, &t) in tabla.iter().take(9).enumerate() {
            Self::entrada(m, puerto, i as u32, t);
        }
        let nivel = ajustes.first().map_or(0, |&a| indice_nivel(a));
        let t = tabla.get(nivel).ok_or_else(|| Fallo::protocolo("la tabla de niveles no llega a ese ajuste"))?;
        Self::refuerzo(m, puerto, u32::from(t.2));
        Ok(())
    }

    fn entrada_ddi(&self, ajustes: &[Ajuste]) -> u32 {
        ajustes.first().map_or(0, |&a| indice_nivel(a).min(8) as u32)
    }

    fn limites_dp(&self, _puerto: u8) -> Limites {
        Limites { carriles: 4, simbolo_khz: 540_000, voltaje: 2, preenfasis: 3, patron3: true, patron4: false }
    }

    fn soltar_reloj(&mut self, m: &Mmio, puerto: u8) {
        let Some(pll) = Self::pll_de(m, puerto) else { return };
        m.cambiar(DPLL_CTRL2, 0, 1 << (u32::from(puerto) + 15));
        if !Self::en_uso(m, pll, puerto) {
            Self::apagar_pll(m, pll);
        }
    }
}
