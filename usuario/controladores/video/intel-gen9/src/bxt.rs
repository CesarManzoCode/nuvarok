//! Broxton (Apollo Lake) y Gemini Lake: un PLL por puerto y el PHY DDI, con sus
//! niveles en el propio PHY (I-090).

use alloc::format;

use controlador::espera;
use controlador::fallo::Fallo;
use intel_graficas::{Mmio, Plataforma, indice_nivel};
use pantalla::enlace::{Ajuste, Limites};

const PWRON: u32 = 0x13_8090;
const PLL: u32 = 0x4_6074;
const PLL_ENCENDIDO: u32 = 1 << 31;
const PLL_FIJO: u32 = 1 << 30;
const PLL_SIN_SSC: u32 = 1 << 27;
const PLL_ENERGIA: u32 = 1 << 26;
const PLL_CON_ENERGIA: u32 = 1 << 25;

/// El margen, la escala, si se escala y el desénfasis de cada nivel.
type Nivel = (u8, u8, bool, u8);
const DP: [Nivel; 10] = [
    (52, 0x9a, false, 128),
    (78, 0x9a, false, 85),
    (104, 0x9a, false, 64),
    (154, 0x9a, false, 43),
    (77, 0x9a, false, 128),
    (116, 0x9a, false, 85),
    (154, 0x9a, false, 64),
    (102, 0x9a, false, 128),
    (154, 0x9a, false, 85),
    (154, 0x9a, true, 128),
];
/// El nivel de HDMI de fábrica (1200 mV sin desénfasis).
const HDMI: Nivel = (154, 0x9a, true, 128);

/// Los divisores de un PLL: `p1`, `p2` y `m2` en punto fijo de 22 bits (`m1` es
/// 2 y `n` 1), sobre una referencia de 100 MHz.
#[derive(Clone, Copy)]
struct Divisores {
    p1: u32,
    p2: u32,
    m2: u32,
}

const REFERENCIA_KHZ: u64 = 100_000;

fn vco_khz(d: Divisores) -> u64 {
    (REFERENCIA_KHZ * 2 * u64::from(d.m2) + (1 << 21)) >> 22
}

pub struct Bxt {
    pub glk: bool,
}

impl Bxt {
    /// El PHY de un puerto (A, B o C) y su canal.
    fn canal(&self, puerto: u8) -> (u8, u32) {
        match (self.glk, puerto) {
            (_, 0) => (1, 0),
            (true, 2) => (2, 0),
            (false, 2) => (0, 1),
            _ => (0, 0),
        }
    }

    fn base(phy: u8) -> u32 {
        match phy {
            0 => 0x6_c000,
            1 => 0x16_2000,
            _ => 0x16_3000,
        }
    }

    /// Un registro común del PHY, dado por su dirección en el PHY 0.
    fn comun(phy: u8, registro: u32) -> u32 {
        Self::base(phy) + (registro - 0x6_c000)
    }

    /// Un registro de un canal, por sus direcciones en los canales del PHY 0.
    fn de_canal(&self, puerto: u8, canal0: u32, canal1: u32) -> u32 {
        let (phy, canal) = self.canal(puerto);
        Self::comun(phy, canal0) + canal * (canal1 - canal0)
    }

    fn de_carril(&self, puerto: u8, carril: u32, canal0: u32, canal1: u32) -> u32 {
        self.de_canal(puerto, canal0, canal1) + (carril >> 1) * 0x200 + (carril & 1) * 0x80
    }

    fn mascara_energia(&self, phy: u8) -> u32 {
        match (self.glk, phy) {
            (_, 0) => 1,
            (false, _) => 1 << 1,
            (true, 1) => 1 << 3,
            (true, _) => 1 << 1,
        }
    }

    fn familia_ctl(phy: u8) -> u32 {
        match phy {
            0 => 0x6_4c90,
            1 => 0x6_4c80,
            _ => 0x6_4ca0,
        }
    }

    fn andando(&self, m: &Mmio, phy: u8) -> bool {
        m.leer(PWRON) & self.mascara_energia(phy) != 0
            && m.leer(Self::comun(phy, 0x6_c000)) & (1 << 16 | 1 << 7) == 1 << 16
            && m.leer(Self::familia_ctl(phy)) & 1 << 31 != 0
    }

    /// Enciende el PHY si no lo está (tras despertar, o si el firmware no usó
    /// ese puerto). Los que no tienen resistencia de calibración copian la del 1.
    fn iniciar_phy(&self, m: &Mmio, phy: u8) -> Result<(), Fallo> {
        if self.andando(m, phy) {
            return Ok(());
        }
        let calibrador = (phy != 1).then_some(1u8);
        if let Some(c) = calibrador {
            self.iniciar_phy(m, c)?;
        }
        m.cambiar(PWRON, 0, self.mascara_energia(phy));
        m.esperar("el PHY no tomó energía", Self::comun(phy, 0x6_c000), 1 << 16 | 1 << 7, 1 << 16, 10_000)?;
        // Desvíos de la resistencia y ahorro de energía.
        m.cambiar(Self::comun(phy, 0x6_c024), 0xff << 8, 0xe4 << 8);
        m.cambiar(Self::comun(phy, 0x6_c028), 0xff << 8, 0xe4 << 8);
        m.cambiar(Self::comun(phy, 0x6_c070), 0, 1 << 23 | 1 << 22 | 3);
        if !self.glk && phy == 0 {
            m.cambiar(Self::comun(phy, 0x6_c358), 0, 1 << 28);
        }
        if let Some(c) = calibrador {
            m.esperar("el PHY no terminó de calibrar", Self::comun(c, 0x6_c18c), 1 << 22, 1 << 22, 10_000)?;
            let codigo = m.leer(Self::comun(c, 0x6_c198)) >> 24;
            m.escribir(Self::comun(phy, 0x6_c198), codigo << 16 | codigo << 8 | codigo);
            m.cambiar(Self::comun(phy, 0x6_c1a0), 0, 1 << 15 | 1 << 1);
        }
        if self.glk {
            espera::pausa_us(20);
        }
        m.cambiar(Self::familia_ctl(phy), 0, 1 << 31);
        Ok(())
    }

    /// Los divisores para TMDS: los que dan el reloj pedido con el menor error,
    /// y entre los buenos, el posdivisor más grande.
    fn divisores_tmds(khz: u32) -> Result<Divisores, Fallo> {
        let mut mejor: Option<Divisores> = None;
        let (mut mejor_error, mut mejor_p) = (1_000_000u64, 0u32);
        for p1 in (2..=4u32).rev() {
            let mut p2 = 20u32;
            while p2 >= 1 {
                let p = p1 * p2 * 5;
                let objetivo = u64::from(khz) * u64::from(p);
                let m2 = ((objetivo << 22) + REFERENCIA_KHZ) / (REFERENCIA_KHZ * 2);
                if (2 << 22..=255 << 22).contains(&m2) {
                    let d = Divisores { p1, p2, m2: m2 as u32 };
                    let vco = vco_khz(d);
                    let reloj = (vco + u64::from(p) / 2) / u64::from(p);
                    if (4_800_000..=6_700_000).contains(&vco) && (25_000..=594_000).contains(&reloj) {
                        let error = 1_000_000 * reloj.abs_diff(u64::from(khz)) / u64::from(khz.max(1));
                        let gana = error < 100 && p > mejor_p;
                        if gana || error + 10 < mejor_error {
                            (mejor, mejor_error, mejor_p) = (Some(d), if gana { 0 } else { error }, p);
                        }
                    }
                }
                p2 -= if p2 > 10 { 2 } else { 1 };
            }
        }
        mejor.ok_or_else(|| Fallo::no_soportado(&format!("{khz} kHz: el PLL del puerto no llega")))
    }

    fn divisores_dp(simbolo_khz: u32) -> Result<Divisores, Fallo> {
        let d = |p1, p2, m2| Divisores { p1, p2, m2 };
        Ok(match simbolo_khz {
            162_000 => d(4, 2, 0x819_999a),
            216_000 => d(3, 2, 0x819_999a),
            243_000 => d(4, 1, 0x613_3333),
            270_000 => d(4, 1, 0x6c0_0000),
            324_000 => d(4, 1, 0x819_999a),
            432_000 => d(3, 1, 0x819_999a),
            540_000 => d(2, 1, 0x6c0_0000),
            _ => return Err(Fallo::no_soportado(&format!("un enlace a {simbolo_khz} kHz"))),
        })
    }

    fn apagar_pll(&self, m: &Mmio, puerto: u8) {
        let r = PLL + u32::from(puerto) * 4;
        m.cambiar(r, PLL_ENCENDIDO, 0);
        m.asentar(r);
        if self.glk {
            m.cambiar(r, PLL_ENERGIA, 0);
            let _ = m.esperar("el PLL no quedó sin energía", r, PLL_CON_ENERGIA, 0, 200);
        }
    }

    /// `khz` es el reloj TMDS o el del enlace.
    fn programar_pll(&self, m: &Mmio, puerto: u8, d: Divisores, khz: u32) -> Result<(), Fallo> {
        let vco = vco_khz(d);
        // (proporcional, integral, ganancia, cuenta de calibración)
        let (prop, integral, ganancia, cuenta) = match vco {
            6_200_000..=6_700_000 => (4, 9, 3, 8),
            5_400_000 => (3, 8, 1, 9),
            4_800_000..6_200_000 => (5, 11, 3, 9),
            _ => return Err(Fallo::no_soportado(&format!("un oscilador a {vco} kHz"))),
        };
        let escalonado = match khz {
            270_001.. => 0x18,
            135_001.. => 0x0d,
            67_001.. => 0x07,
            33_001.. => 0x04,
            _ => 0x02,
        };
        self.iniciar_phy(m, self.canal(puerto).0)?;
        self.apagar_pll(m, puerto);
        let r = PLL + u32::from(puerto) * 4;
        m.cambiar(r, 0, PLL_SIN_SSC);
        if self.glk {
            m.cambiar(r, 0, PLL_ENERGIA);
            m.esperar("el PLL no tomó energía", r, PLL_CON_ENERGIA, PLL_CON_ENERGIA, 200)?;
        }
        let ebb4 = self.de_canal(puerto, 0x6_c038, 0x6_c344);
        m.cambiar(ebb4, 1 << 13, 0);
        m.cambiar(self.de_canal(puerto, 0x6_c034, 0x6_c340), 7 << 13 | 0x1f << 8, d.p1 << 13 | d.p2 << 8);
        let pll = self.de_canal(puerto, 0x6_c100, 0x6_c380);
        m.cambiar(pll, 0xff, d.m2 >> 22);
        m.cambiar(pll + 4, 0xf << 8, 1 << 8);
        let fraccion = d.m2 & 0x3f_ffff;
        m.cambiar(pll + 8, 0x3f_ffff, fraccion);
        m.cambiar(pll + 12, 1 << 16, u32::from(fraccion != 0) << 16);
        m.cambiar(pll + 24, 7 << 16 | 0x1f << 8 | 0xf, ganancia << 16 | integral << 8 | prop);
        m.cambiar(pll + 32, 0x3ff, cuenta);
        m.cambiar(pll + 36, 7 << 1, 5 << 1);
        m.cambiar(pll + 40, 1 << 27 | 0xf << 10, 1 << 27 | 15 << 10);
        // Recalibrar con lo nuevo y volver a dar el reloj de 10 bits.
        m.cambiar(ebb4, 0, 1 << 14);
        m.cambiar(ebb4, 0, 1 << 14 | 1 << 13);
        m.cambiar(r, 0, PLL_ENCENDIDO);
        m.asentar(r);
        m.esperar("el PLL no enganchó", r, PLL_FIJO, PLL_FIJO, 200)?;
        if self.glk {
            let dw5 = m.leer(self.de_carril(puerto, 0, 0x6_c514, 0x6_c914));
            m.escribir(self.de_canal(puerto, 0x6_cd14, 0x6_cf14), dw5 | 1 << 8);
        }
        let dw12 = m.leer(self.de_canal(puerto, 0x6_c430, 0x6_c830)) & !(1 << 6 | 0x1f);
        m.escribir(self.de_canal(puerto, 0x6_cc30, 0x6_ce30), dw12 | 1 << 6 | escalonado);
        Ok(())
    }

    fn niveles(&self, m: &Mmio, puerto: u8, niveles: &[Nivel]) {
        let dw10 = self.de_canal(puerto, 0x6_c428, 0x6_c828);
        let grupo = self.de_canal(puerto, 0x6_cc28, 0x6_ce28);
        const CALCULAR: u32 = 1 << 31 | 1 << 30;
        m.escribir(grupo, m.leer(dw10) & !CALCULAR);
        for (carril, &(margen, escala, escalar, desenfasis)) in (0u32..4).zip(niveles) {
            let dw2 = self.de_carril(puerto, carril, 0x6_c508, 0x6_c908);
            m.cambiar(dw2, 0xff << 16 | 0xff << 8, u32::from(margen) << 16 | u32::from(escala) << 8);
            m.cambiar(self.de_carril(puerto, carril, 0x6_c50c, 0x6_c90c), 1 << 26, u32::from(escalar) << 26);
            m.cambiar(self.de_carril(puerto, carril, 0x6_c510, 0x6_c910), 0xff << 24, u32::from(desenfasis) << 24);
        }
        m.escribir(grupo, m.leer(dw10) | CALCULAR);
    }
}

impl Plataforma for Bxt {
    fn cambia_reloj(&self, puerto: u8) -> bool {
        puerto <= 2
    }

    fn reloj_tmds(&mut self, m: &Mmio, puerto: u8, khz: u32) -> Result<(), Fallo> {
        let d = Self::divisores_tmds(khz)?;
        self.programar_pll(m, puerto, d, khz)
    }

    fn niveles_tmds(&mut self, m: &Mmio, puerto: u8, _khz: u32) -> Result<(), Fallo> {
        self.niveles(m, puerto, &[HDMI; 4]);
        Ok(())
    }

    fn reloj_dp(&mut self, m: &Mmio, puerto: u8, simbolo_khz: u32) -> Result<(), Fallo> {
        let d = Self::divisores_dp(simbolo_khz)?;
        self.programar_pll(m, puerto, d, simbolo_khz)
    }

    fn niveles_dp(&mut self, m: &Mmio, puerto: u8, _simbolo_khz: u32, ajustes: &[Ajuste]) -> Result<(), Fallo> {
        let primero = ajustes.first().copied().unwrap_or(Ajuste { voltaje: 0, preenfasis: 0 });
        let mut niveles = [DP[0]; 4];
        for (carril, n) in niveles.iter_mut().enumerate() {
            let a = ajustes.get(carril).copied().unwrap_or(primero);
            *n = DP.get(indice_nivel(a)).copied().ok_or_else(|| Fallo::protocolo("la tabla de niveles no llega a ese ajuste"))?;
        }
        self.niveles(m, puerto, &niveles);
        Ok(())
    }

    fn limites_dp(&self, _puerto: u8) -> Limites {
        Limites { carriles: 4, simbolo_khz: 540_000, voltaje: 3, preenfasis: 3, patron3: true, patron4: false }
    }

    fn alimentar_carriles(&mut self, m: &Mmio, puerto: u8, carriles: u8, _girados: bool) -> Result<(), Fallo> {
        // Qué carriles van con la latencia afinada según cuántos se usan.
        let afinados: u32 = match carriles {
            4 => 0b1101,
            2 => 0b0101,
            _ => 0,
        };
        for carril in 0..4u32 {
            m.cambiar(self.de_carril(puerto, carril, 0x6_c538, 0x6_c938), 1 << 30, (afinados >> carril & 1) << 30);
        }
        Ok(())
    }

    fn soltar_reloj(&mut self, m: &Mmio, puerto: u8) {
        if puerto <= 2 {
            self.apagar_pll(m, puerto);
        }
    }
}
