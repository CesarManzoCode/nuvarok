//! Ice Lake a Raptor Lake: el PLL combo y el PHY combo de los puertos fijos
//! (I-090); los USB-C/Thunderbolt van por `tc`.

use alloc::format;

use controlador::espera;
use controlador::fallo::Fallo;
use intel_graficas::plataforma::UsbC;
use intel_graficas::{Familia, Mmio, Plataforma, indice_nivel};
use pantalla::enlace::{Ajuste, Limites};

use crate::tablas::*;
use crate::tc::TipoC;

const DSSM: u32 = 0x51004;
const DPCLKA: u32 = 0x16_4280;
const DPCLKA_DG1_B: u32 = 0x16_c280;
const DPCLKA_ADLS_B: u32 = 0x16_42bc;
const PLL_ENCENDIDO: u32 = 1 << 31;
const PLL_FIJO: u32 = 1 << 30;
const PLL_ENERGIA: u32 = 1 << 27;
const PLL_CON_ENERGIA: u32 = 1 << 26;

// Registros del PHY combo, desde su base.
const CL_DW5: u32 = 0x14;
const CL_DW10: u32 = 0x28;
const COMP_DW0: u32 = 0x100;
const COMP_DW1: u32 = 0x104;
const COMP_DW3: u32 = 0x10c;
const COMP_DW8: u32 = 0x120;
const COMP_DW9: u32 = 0x124;
const COMP_DW10: u32 = 0x128;
const PCS_GRP: u32 = 0x600;
const PCS_LN0: u32 = 0x800;
const TX_GRP: u32 = 0x680;
const TX_LN0: u32 = 0x880;

pub struct Combo {
    pub familia: Familia,
    carriles: u8,
    /// El reloj que se puso en cada puerto, para la tabla de niveles.
    edp: [bool; 16],
    tc: TipoC,
}

/// Los valores de un PLL combo: `DPLL_CFGCR0` y `CFGCR1` sin su último campo.
#[derive(Clone, Copy)]
struct Divisores {
    entero: u32,
    fraccion: u32,
    pdiv: u32,
    kdiv: u32,
    qdiv: u32,
}

impl Combo {
    pub fn nuevo(familia: Familia) -> Combo {
        Combo { familia, carriles: 4, edp: [false; 16], tc: TipoC::nuevo(familia) }
    }

    fn version12(&self) -> bool {
        !matches!(self.familia, Familia::IceLake | Familia::ElkhartLake | Familia::JasperLake)
    }

    fn adlp(&self) -> bool {
        matches!(self.familia, Familia::AlderLakeP | Familia::AlderLakeN | Familia::RaptorLakeP)
    }

    fn adls(&self) -> bool {
        matches!(self.familia, Familia::AlderLakeS | Familia::RaptorLakeS)
    }

    /// El PHY de un puerto DDI, si es combo.
    fn phy(&self, puerto: u8) -> Option<u32> {
        use Familia::*;
        let p = u32::from(puerto);
        let (phy, tope) = match self.familia {
            AlderLakeS | RaptorLakeS => (if p >= 3 { 1 + p - 3 } else { p }, 4),
            Dg1 | RocketLake => (if p >= 3 { 2 + p - 3 } else { p }, 3),
            ElkhartLake | JasperLake => (if p == 3 { 0 } else { p }, 2),
            AlderLakeP | AlderLakeN | RaptorLakeP => (if p >= 3 { 5 + p - 3 } else { p }, 1),
            _ => (p, 1),
        };
        (phy <= tope).then_some(phy)
    }

    fn base(phy: u32) -> u32 {
        [0x16_2000, 0x6_c000, 0x16_0000, 0x16_1000, 0x16_b000][phy.min(4) as usize]
    }

    /// (registro, bit que corta el reloj, corrimiento del selector).
    fn mux(&self, phy: u32) -> (u32, u32, u32) {
        const CORTE: [u32; 5] = [10, 11, 24, 4, 5];
        match self.familia {
            Familia::Dg1 => (if phy / 2 == 0 { DPCLKA } else { DPCLKA_DG1_B }, phy % 2 + 10, (phy % 2) * 2),
            Familia::AlderLakeS | Familia::RaptorLakeS => {
                (if phy / 3 == 0 { DPCLKA } else { DPCLKA_ADLS_B }, CORTE[phy.min(4) as usize], (phy % 3) * 2)
            }
            Familia::RocketLake => (DPCLKA, phy + 10, [0, 2, 4, 27][phy.min(3) as usize]),
            _ => (DPCLKA, CORTE[phy.min(4) as usize], (phy % 4) * 2),
        }
    }

    /// Los PLL que puede usar el puerto.
    fn posibles(&self, puerto: u8, phy: u32) -> &'static [u32] {
        match self.familia {
            Familia::AlderLakeS | Familia::RaptorLakeS => &[0, 1, 2, 3],
            Familia::Dg1 if phy >= 2 => &[2, 3],
            Familia::RocketLake => &[0, 1, 2],
            Familia::ElkhartLake | Familia::JasperLake if puerto != 0 => &[0, 1, 2],
            _ => &[0, 1],
        }
    }

    /// El PLL que alimenta hoy a `phy`, si su reloj no está cortado.
    fn pll_de(&self, m: &Mmio, phy: u32) -> Option<u32> {
        let (reg, corte, corrimiento) = self.mux(phy);
        let v = m.leer(reg);
        if v & 1 << corte != 0 {
            return None;
        }
        let sel = v >> corrimiento & 3;
        Some(if self.familia == Familia::Dg1 && phy >= 2 { sel + 2 } else { sel })
    }

    /// Los PHY combo que hay.
    fn fisicos(&self) -> u32 {
        match self.familia {
            Familia::AlderLakeS | Familia::RaptorLakeS => 5,
            Familia::Dg1 | Familia::RocketLake => 4,
            Familia::ElkhartLake | Familia::JasperLake => 3,
            _ => 2,
        }
    }

    fn pll_en_uso(&self, m: &Mmio, pll: u32, salvo: u32) -> bool {
        (0..self.fisicos()).any(|phy| phy != salvo && self.pll_de(m, phy) == Some(pll))
    }

    fn elegir_pll(&self, m: &Mmio, puerto: u8, phy: u32) -> Result<u32, Fallo> {
        let posibles = self.posibles(puerto, phy);
        // El que ya tiene, si nadie más lo usa.
        if let Some(actual) = self.pll_de(m, phy)
            && posibles.contains(&actual)
            && !self.pll_en_uso(m, actual, phy)
        {
            return Ok(actual);
        }
        posibles.iter().copied().find(|&p| !self.pll_en_uso(m, p, phy)).ok_or_else(|| Fallo::no_soportado("otro reloj de puerto: todos los PLL están en uso"))
    }

    fn habilitacion(&self, pll: u32) -> u32 {
        match (self.familia, pll) {
            (Familia::Dg1, 2) => 0x4_6030,
            (Familia::Dg1, 3) => 0x4_6034,
            (Familia::ElkhartLake | Familia::JasperLake, 2) => 0x4_6030,
            (_, 0) => 0x4_6010,
            (_, 1) => 0x4_6014,
            (_, 2) => 0x4_6018,
            _ => 0x4_6030,
        }
    }

    fn cfgcr(&self, pll: u32) -> (u32, u32) {
        let pll = pll.min(3);
        match self.familia {
            Familia::IceLake | Familia::ElkhartLake | Familia::JasperLake => {
                // El cuarto de Elkhart Lake es el «DPLL4».
                let n = if pll == 2 { 4 } else { pll };
                (0x16_4000 + n * 0x80, 0x16_4004 + n * 0x80)
            }
            Familia::Dg1 if pll >= 2 => (0x16_c284 + (pll - 2) * 8, 0x16_c288 + (pll - 2) * 8),
            Familia::AlderLakeS | Familia::RaptorLakeS if pll == 2 => (0x16_4294, 0x16_4298),
            Familia::AlderLakeS | Familia::RaptorLakeS if pll == 3 => (0x16_42c0, 0x16_42c4),
            _ => (0x16_4284 + pll * 8, 0x16_4288 + pll * 8),
        }
    }

    fn apagar_pll(&self, m: &Mmio, pll: u32) {
        let r = self.habilitacion(pll);
        m.cambiar(r, PLL_ENCENDIDO, 0);
        let _ = m.esperar("el PLL no soltó", r, PLL_FIJO, 0, 1000);
        m.cambiar(r, PLL_ENERGIA, 0);
        let _ = m.esperar("el PLL no quedó sin energía", r, PLL_CON_ENERGIA, 0, 1000);
    }

    /// El cristal de referencia, en kHz.
    fn referencia(m: &Mmio) -> Result<u32, Fallo> {
        match m.leer(DSSM) >> 29 {
            0 => Ok(24_000),
            1 => Ok(19_200),
            2 => Ok(38_400),
            n => Err(Fallo::protocolo(format!("el cristal de referencia dice {n}, que no existe"))),
        }
    }

    fn poner_reloj(&mut self, m: &Mmio, puerto: u8, d: Divisores) -> Result<(), Fallo> {
        let phy = self.phy(puerto).ok_or_else(|| intel_graficas::plataforma::sin_reloj(puerto))?;
        self.iniciar_phy(m, phy);
        let pll = self.elegir_pll(m, puerto, phy)?;
        let (mux, corte, corrimiento) = self.mux(phy);
        m.cambiar(mux, 0, 1 << corte);
        self.apagar_pll(m, pll);

        let r = self.habilitacion(pll);
        m.cambiar(r, 0, PLL_ENERGIA);
        m.esperar("el PLL no tomó energía", r, PLL_CON_ENERGIA, PLL_CON_ENERGIA, 1000)?;
        let mut fraccion = d.fraccion;
        // Con cristal de 38,4 MHz el PLL divide la fracción por dos.
        if self.version12() && Self::referencia(m)? == 38_400 {
            fraccion = fraccion.div_ceil(2);
        }
        let (cfgcr0, cfgcr1) = self.cfgcr(pll);
        m.escribir(cfgcr0, fraccion << 10 | d.entero);
        let central = if self.version12() { 0 } else { 3 };
        m.escribir(cfgcr1, d.qdiv << 10 | u32::from(d.qdiv > 1) << 9 | d.kdiv << 6 | d.pdiv << 2 | central);
        m.asentar(cfgcr1);
        m.cambiar(r, 0, PLL_ENCENDIDO);
        m.esperar("el PLL no enganchó", r, PLL_FIJO, PLL_FIJO, 1000)?;

        let valor = if self.familia == Familia::Dg1 { pll % 2 } else { pll };
        m.cambiar(mux, 3 << corrimiento, valor << corrimiento);
        m.cambiar(mux, 1 << corte, 0);
        m.asentar(mux);
        Ok(())
    }

    /// Los divisores para una señal TMDS de `khz`: el DCO más centrado.
    fn divisores_tmds(khz: u32, referencia: u32) -> Result<Divisores, Fallo> {
        const DIVISORES: [u32; 46] = [
            2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 24, 28, 30, 32, 36, 40, 42, 44, 48, 50, 52, 54, 56, 60, 64, 66, 68, 70, 72, 76, 78, 80, 84, 88, 90,
            92, 96, 98, 100, 102, 3, 5, 7, 9, 15, 21,
        ];
        let referencia = if referencia == 38_400 { 19_200 } else { referencia };
        let afe = u64::from(khz) * 5;
        let (minimo, maximo) = (7_998_000u64, 10_000_000u64);
        let medio = (minimo + maximo) / 2;
        let (div, dco) = DIVISORES
            .iter()
            .map(|&d| (d, afe * u64::from(d)))
            .filter(|&(_, dco)| dco >= minimo && dco <= maximo)
            .min_by_key(|&(_, dco)| dco.abs_diff(medio))
            .ok_or_else(|| Fallo::no_soportado(&format!("{khz} kHz: el PLL no llega")))?;
        let (p, q, k) = if div % 2 == 0 {
            if div == 2 {
                (2, 1, 1)
            } else if div % 4 == 0 {
                (2, div / 4, 2)
            } else if div % 6 == 0 {
                (3, div / 6, 2)
            } else if div % 5 == 0 {
                (5, div / 10, 2)
            } else {
                (7, div / 14, 2)
            }
        } else if matches!(div, 3 | 5 | 7) {
            (div, 1, 1)
        } else {
            (div / 3, 1, 3)
        };
        let dco = (dco << 15) / u64::from(referencia);
        Ok(Divisores {
            entero: (dco >> 15) as u32,
            fraccion: (dco & 0x7fff) as u32,
            pdiv: match p {
                2 => 1,
                3 => 2,
                5 => 4,
                _ => 8,
            },
            kdiv: if k == 3 { 4 } else { k },
            qdiv: q,
        })
    }

    /// Los de cada reloj de enlace DisplayPort, ya codificados.
    fn divisores_dp(simbolo_khz: u32, referencia: u32) -> Result<Divisores, Fallo> {
        let d = |entero, fraccion, pdiv, kdiv, qdiv| Divisores { entero, fraccion, pdiv, kdiv, qdiv };
        let de_24 = referencia == 24_000;
        Ok(match (simbolo_khz, de_24) {
            (540_000, true) => d(0x151, 0x4000, 2, 1, 0),
            (270_000, true) => d(0x151, 0x4000, 2, 2, 0),
            (162_000, true) => d(0x151, 0x4000, 4, 2, 0),
            (324_000, true) => d(0x151, 0x4000, 4, 1, 0),
            (216_000, true) => d(0x168, 0, 1, 2, 2),
            (432_000, true) => d(0x168, 0, 1, 2, 0),
            (648_000, true) => d(0x195, 0, 2, 1, 0),
            (810_000, true) => d(0x151, 0x4000, 1, 1, 0),
            (540_000, false) => d(0x1a5, 0x7000, 2, 1, 0),
            (270_000, false) => d(0x1a5, 0x7000, 2, 2, 0),
            (162_000, false) => d(0x1a5, 0x7000, 4, 2, 0),
            (324_000, false) => d(0x1a5, 0x7000, 4, 1, 0),
            (216_000, false) => d(0x1c2, 0, 1, 2, 2),
            (432_000, false) => d(0x1c2, 0, 1, 2, 0),
            (648_000, false) => d(0x1fa, 0x2000, 2, 1, 0),
            (810_000, false) => d(0x1a5, 0x7000, 1, 1, 0),
            _ => return Err(Fallo::no_soportado(&format!("un enlace a {simbolo_khz} kHz"))),
        })
    }

    /// Enciende la compensación del PHY si el firmware no lo hizo.
    fn iniciar_phy(&self, m: &Mmio, phy: u32) {
        let base = Self::base(phy);
        let misc = match self.familia {
            Familia::AlderLakeS | Familia::RaptorLakeS => phy == 0,
            Familia::ElkhartLake | Familia::JasperLake | Familia::RocketLake | Familia::Dg1 => phy < 2,
            _ => true,
        };
        let reg_misc = 0x6_4c00 + phy * 4;
        let apagado = misc && m.leer(reg_misc) & 1 << 23 != 0;
        if m.leer(base + COMP_DW0) & 1 << 31 != 0 && !apagado {
            return;
        }
        // El maestro de referencia de los demás va primero.
        let maestro = if matches!(self.familia, Familia::AlderLakeS | Familia::RaptorLakeS) && phy > 3 {
            Some(3)
        } else if matches!(self.familia, Familia::Dg1 | Familia::RocketLake) && phy == 3 {
            Some(2)
        } else {
            (phy != 0).then_some(0)
        };
        if let Some(otro) = maestro.filter(|&x| x != phy) {
            self.iniciar_phy(m, otro);
        }
        if misc {
            m.cambiar(reg_misc, 1 << 23, 0);
        }
        if self.version12() {
            let v = m.leer(base + TX_LN0 + 8 * 4) & !(3 << 29);
            m.escribir(base + TX_GRP + 8 * 4, v | 1 << 31 | 1 << 29);
            let v = m.leer(base + PCS_LN0 + 4) & !(3 << 20);
            m.escribir(base + PCS_GRP + 4, v);
        }
        // Proceso y tensión de la pastilla.
        let info = m.leer(base + COMP_DW3);
        let (dw1, dw9, dw10) = match (info >> 24 & 3, info >> 26 & 7) {
            (0, _) => (0, 0x62ab_67bb, 0x5191_4f96),
            (1, 0) => (0, 0x86e1_72c7, 0x77ca_5eab),
            (1, _) => (0, 0x93f8_7fe1, 0x8ae8_71c5),
            (_, 0) => (0, 0x98fa_82dd, 0x89e4_6dc1),
            _ => (0x0044_0000, 0x9a00_ab25, 0x8ae3_8ff1),
        };
        m.cambiar(base + COMP_DW1, 0xff << 16 | 0xff, dw1);
        m.escribir(base + COMP_DW9, dw9);
        m.escribir(base + COMP_DW10, dw10);
        let es_maestro = phy == 0
            || matches!(self.familia, Familia::AlderLakeS | Familia::RaptorLakeS) && phy == 3
            || matches!(self.familia, Familia::Dg1 | Familia::RocketLake) && phy == 2;
        if es_maestro {
            m.cambiar(base + COMP_DW8, 0, 1 << 24);
        }
        m.cambiar(base + COMP_DW0, 0, 1 << 31);
        m.cambiar(base + CL_DW5, 0, 1 << 4);
    }

    /// Carga amplitud y énfasis: una entrada de la tabla por carril.
    fn programar(&self, m: &Mmio, phy: u32, khz: u32, dp: bool, niveles: [Combo5; 4]) {
        let base = Self::base(phy);
        let pcs = m.leer(base + PCS_LN0 + 4) & !(1 << 26);
        m.escribir(base + PCS_GRP + 4, pcs | u32::from(dp) << 26);
        for ln in 0..4u32 {
            // Hasta 6 GHz, los carriles usados menos el primero cargan juntos.
            let carga = khz <= 600_000 && ln != 0 && (self.carriles == 4 || ln < 3);
            m.cambiar(base + TX_LN0 + ln * 0x100 + 4 * 4, 1 << 31, u32::from(carga) << 31);
        }
        m.cambiar(base + CL_DW5, 0, 3);
        let dw5 = base + TX_LN0 + 5 * 4;
        let v = m.leer(dw5) & !(1 << 31);
        m.escribir(base + TX_GRP + 5 * 4, v);
        let v = m.leer(dw5) & !(7 << 18 | 7 << 3 | 1 << 25 | 1 << 26 | 1 << 30 | 1 << 29);
        m.escribir(base + TX_GRP + 5 * 4, v | 2 << 18 | 6 << 3 | 1 << 29);
        for (ln, t) in niveles.iter().enumerate() {
            let tx = base + TX_LN0 + ln as u32 * 0x100;
            let [amplitud, n, cursor, post2, post1] = t.map(u32::from);
            m.cambiar(tx + 2 * 4, 1 << 15 | 7 << 11 | 0xff, (amplitud >> 3) << 15 | (amplitud & 7) << 11 | 0x98);
            m.cambiar(tx + 4 * 4, 0x3f << 12 | 0x3f << 6 | 0x3f, post1 << 12 | post2 << 6 | cursor);
            m.cambiar(tx + 7 * 4, 0x7f << 24, n << 24);
        }
        let v = m.leer(dw5);
        m.escribir(base + TX_GRP + 5 * 4, v | 1 << 31);
    }

    /// La tabla de DisplayPort de la plataforma para ese reloj de enlace.
    fn tabla_dp(&self, simbolo_khz: u32, edp: bool) -> &'static [Combo5] {
        use Familia::*;
        let alta = simbolo_khz > 270_000;
        if edp && simbolo_khz > 540_000 && self.adlp() {
            return ADLP_COMBO_PHY_TRANS_DP_HBR2_EDP_HBR3;
        }
        if edp && simbolo_khz > 540_000 {
            return ICL_COMBO_PHY_TRANS_DP_HBR2_EDP_HBR3;
        }
        match self.familia {
            ElkhartLake => EHL_COMBO_PHY_TRANS_DP,
            IceLake | JasperLake => ICL_COMBO_PHY_TRANS_DP_HBR2_EDP_HBR3,
            TigerLake if alta => TGL_COMBO_PHY_TRANS_DP_HBR2,
            TigerLake => TGL_COMBO_PHY_TRANS_DP_HBR,
            Dg1 if alta => DG1_COMBO_PHY_TRANS_DP_HBR2_HBR3,
            Dg1 => DG1_COMBO_PHY_TRANS_DP_RBR_HBR,
            RocketLake if alta => RKL_COMBO_PHY_TRANS_DP_HBR2_HBR3,
            RocketLake => RKL_COMBO_PHY_TRANS_DP_HBR,
            AlderLakeS | RaptorLakeS if alta => ADLS_COMBO_PHY_TRANS_DP_HBR2_HBR3,
            AlderLakeS | RaptorLakeS => TGL_COMBO_PHY_TRANS_DP_HBR,
            _ if alta => ADLP_COMBO_PHY_TRANS_DP_HBR2_HBR3,
            _ => ADLP_COMBO_PHY_TRANS_DP_HBR,
        }
    }
}

/// Una entrada de las tablas combo (el nombre `Combo` lo usa la plataforma).
type Combo5 = [u8; 5];

impl Plataforma for Combo {
    fn usb_c(&mut self, m: &Mmio, puerto: u8, en_uso: bool) -> Option<Result<UsbC, Fallo>> {
        let tc = self.tc.indice(puerto)?;
        Some(self.tc.mirar(m, puerto, tc, en_uso))
    }

    fn cambia_reloj(&self, puerto: u8) -> bool {
        self.phy(puerto).is_some() || self.tc.indice(puerto).is_some()
    }

    fn reloj_tmds(&mut self, m: &Mmio, puerto: u8, khz: u32) -> Result<(), Fallo> {
        if let Some(tc) = self.tc.indice(puerto) {
            return self.tc.poner_reloj(m, puerto, tc, khz, false);
        }
        let d = Self::divisores_tmds(khz, Self::referencia(m)?)?;
        self.carriles = 4;
        if let Some(e) = self.edp.get_mut(usize::from(puerto)) {
            *e = false;
        }
        self.poner_reloj(m, puerto, d)
    }

    fn niveles_tmds(&mut self, m: &Mmio, puerto: u8, khz: u32) -> Result<(), Fallo> {
        if let Some(tc) = self.tc.indice(puerto) {
            return self.tc.niveles(m, tc, khz, None);
        }
        let phy = self.phy(puerto).ok_or_else(|| intel_graficas::plataforma::sin_reloj(puerto))?;
        // La última entrada es la de fábrica.
        let t = *ICL_COMBO_PHY_TRANS_HDMI.last().ok_or_else(|| Fallo::protocolo("tabla de niveles vacía"))?;
        self.programar(m, phy, khz, false, [t; 4]);
        Ok(())
    }

    fn reloj_dp(&mut self, m: &Mmio, puerto: u8, simbolo_khz: u32) -> Result<(), Fallo> {
        if let Some(tc) = self.tc.indice(puerto) {
            return self.tc.poner_reloj(m, puerto, tc, simbolo_khz, true);
        }
        let d = Self::divisores_dp(simbolo_khz, Self::referencia(m)?)?;
        if let Some(e) = self.edp.get_mut(usize::from(puerto)) {
            *e = puerto == 0 && !matches!(self.familia, Familia::Dg1);
        }
        self.poner_reloj(m, puerto, d)
    }

    fn niveles_dp(&mut self, m: &Mmio, puerto: u8, simbolo_khz: u32, ajustes: &[Ajuste]) -> Result<(), Fallo> {
        if let Some(tc) = self.tc.indice(puerto) {
            return self.tc.niveles(m, tc, simbolo_khz, Some(ajustes));
        }
        let phy = self.phy(puerto).ok_or_else(|| intel_graficas::plataforma::sin_reloj(puerto))?;
        let tabla = self.tabla_dp(simbolo_khz, self.edp.get(usize::from(puerto)).copied().unwrap_or(false));
        let primero = ajustes.first().copied().unwrap_or(Ajuste { voltaje: 0, preenfasis: 0 });
        let mut niveles = [[0; 5]; 4];
        for (ln, n) in niveles.iter_mut().enumerate() {
            let a = ajustes.get(ln).copied().unwrap_or(primero);
            *n = tabla.get(indice_nivel(a)).copied().ok_or_else(|| Fallo::protocolo("la tabla de niveles no llega a ese ajuste"))?;
        }
        self.programar(m, phy, simbolo_khz, true, niveles);
        Ok(())
    }

    fn limites_dp(&self, puerto: u8) -> Limites {
        if let Some(tc) = self.tc.indice(puerto) {
            let carriles = self.tc.carriles(tc);
            return Limites { carriles, simbolo_khz: 810_000, voltaje: 3, preenfasis: 3, patron3: true, patron4: self.version12() };
        }
        // Ice Lake y Elkhart Lake llegan a HBR3 solo en el panel.
        let simbolo_khz = match self.familia {
            Familia::IceLake if puerto != 0 => 540_000,
            Familia::ElkhartLake | Familia::JasperLake => 540_000,
            _ => 810_000,
        };
        Limites { carriles: 4, simbolo_khz, voltaje: 3, preenfasis: 3, patron3: true, patron4: self.version12() }
    }

    fn alimentar_carriles(&mut self, m: &Mmio, puerto: u8, carriles: u8, girados: bool) -> Result<(), Fallo> {
        self.carriles = carriles;
        if let Some(tc) = self.tc.indice(puerto) {
            self.tc.alimentar_carriles(m, tc, carriles, girados);
            return Ok(());
        }
        let Some(phy) = self.phy(puerto) else { return Ok(()) };
        let fuera: u32 = match (carriles, girados) {
            (1, false) => 0xe,
            (1, true) => 0x7,
            (2, false) => 0xc,
            (2, true) => 0x3,
            _ => 0,
        };
        m.cambiar(Self::base(phy) + CL_DW10, 0xf << 4, fuera << 4);
        espera::pausa_us(10);
        Ok(())
    }

    fn soltar_reloj(&mut self, m: &Mmio, puerto: u8) {
        if let Some(tc) = self.tc.indice(puerto) {
            self.tc.soltar_reloj(m, puerto, tc);
            return;
        }
        let Some(phy) = self.phy(puerto) else { return };
        let Some(pll) = self.pll_de(m, phy) else { return };
        let (mux, corte, _) = self.mux(phy);
        m.cambiar(mux, 0, 1 << corte);
        if !self.pll_en_uso(m, pll, phy) {
            self.apagar_pll(m, pll);
        }
    }
}
