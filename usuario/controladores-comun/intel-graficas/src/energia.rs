//! Energía: el reloj de la pantalla (CDCLK) que hay que reponer al despertar, el
//! reposo de los motores (RC6) y su frecuencia (RPS). Fuentes: I-090.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;

use controlador::espera;
use controlador::fallo::Fallo;
use controlador::familias::video::{Medidas, Perfil};

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

const DC_ESTADO: u32 = 0x45504;
const CDCLK_CTL: u32 = 0x46000;
const CDCLK_SQUASH: u32 = 0x46008;
const CDCLK_PLL: u32 = 0x46070;
const CDCLK_PLL_RAZON: u32 = 0x6d000;
const LCPLL1_CTL: u32 = 0x46010;
const DPLL_CTRL1: u32 = 0x6c058;
const PLL_ENCENDIDO: u32 = 1 << 31;
const PLL_FIJO: u32 = 1 << 30;
const PCODE_CDCLK: u32 = 0x7;
const PCODE_FRECUENCIA_DE: u32 = 0x17;

const RC_CONTROL: u32 = 0xa090;
const PG_ENABLE: u32 = 0xa210;
const RPNSWREQ: u32 = 0xa008;
const RPSTAT1: u32 = 0xa01c;
const RPSTAT1_G12: u32 = 0x1381b4;
const ESPEJO_MTL: u32 = 0xc60;
const ESTADOS_RP: u32 = 0x145998;
const ESTADOS_RP_ATOM: u32 = 0x138170;
const ESTADOS_RP_MTL: u32 = 0x138000;

/// Los estados de bajo consumo de la pantalla quedan apagados.
pub fn sin_estados_dc(m: &Mmio) {
    m.escribir(DC_ESTADO, 0);
    m.asentar(DC_ESTADO);
}

/// El reloj de la pantalla como lo dejó el firmware.
pub struct Relojes {
    ctl: u32,
    squash: u32,
    pll: u32,
    razon: u32,
    lcpll1: u32,
    ctrl1: u32,
}

/// El nivel de tensión que pide cada reloj de pantalla.
fn tension(chip: &Chip, khz: u32) -> u32 {
    let escalones: &[u32] = match chip.familia {
        Familia::Broxton | Familia::GeminiLake => return khz.div_ceil(25_000),
        Familia::Skylake | Familia::KabyLake | Familia::CoffeeLake | Familia::CometLake => &[337_500, 450_000, 540_000],
        Familia::IceLake => &[312_000, 556_800],
        Familia::ElkhartLake | Familia::JasperLake => &[180_000, 312_000, 326_400],
        _ => &[312_000, 326_400, 556_800],
    };
    escalones.iter().filter(|&&e| khz > e).count() as u32
}

impl Relojes {
    pub fn guardar(m: &Mmio) -> Relojes {
        Relojes {
            ctl: m.leer(CDCLK_CTL),
            squash: m.leer(CDCLK_SQUASH),
            pll: m.leer(CDCLK_PLL),
            razon: m.leer(CDCLK_PLL_RAZON),
            lcpll1: m.leer(LCPLL1_CTL),
            ctrl1: m.leer(DPLL_CTRL1),
        }
    }

    /// Avisa al PCU de que va a cambiar el reloj y espera su permiso.
    fn permiso(m: &Mmio) -> Result<(), Fallo> {
        for _ in 0..30 {
            if m.pcode_leer(PCODE_CDCLK, 3)? & 1 != 0 {
                return Ok(());
            }
            espera::pausa_us(100);
        }
        Err(Fallo::plazo("el PCU no dio permiso para cambiar el reloj de la pantalla"))
    }

    /// Vuelve a encender el CDCLK si quedó apagado.
    pub fn reponer(&self, m: &Mmio, chip: &Chip) -> Result<(), Fallo> {
        let khz = ((self.ctl & 0x7ff) + 2) * 500;
        match chip.familia {
            Familia::Skylake | Familia::KabyLake | Familia::CoffeeLake | Familia::CometLake => {
                if m.leer(LCPLL1_CTL) & PLL_ENCENDIDO != 0 || self.lcpll1 & PLL_ENCENDIDO == 0 {
                    return Ok(());
                }
                Self::permiso(m)?;
                const ELECCION: u32 = 3 << 26 | 0x7ff;
                const FORZADO: u32 = 1 << 19;
                let eleccion = self.ctl & ELECCION;
                let mut ctl = m.leer(CDCLK_CTL) & !ELECCION | eleccion | FORZADO;
                m.escribir(CDCLK_CTL, ctl);
                m.asentar(CDCLK_CTL);
                m.cambiar(DPLL_CTRL1, 0x3f, self.ctrl1 & 0x3f);
                m.asentar(DPLL_CTRL1);
                m.cambiar(LCPLL1_CTL, 0, PLL_ENCENDIDO);
                m.esperar("el DPLL0 no enganchó", LCPLL1_CTL, PLL_FIJO, PLL_FIJO, 5_000)?;
                ctl &= !ELECCION;
                m.escribir(CDCLK_CTL, ctl);
                ctl |= eleccion;
                m.escribir(CDCLK_CTL, ctl);
                m.escribir(CDCLK_CTL, ctl & !FORZADO);
                m.asentar(CDCLK_CTL);
                m.pcode_escribir(PCODE_CDCLK, tension(chip, khz))
            }
            _ => {
                if m.leer(CDCLK_PLL) & PLL_ENCENDIDO != 0 || self.pll & PLL_ENCENDIDO == 0 {
                    return Ok(());
                }
                if chip.es_atom9() {
                    m.pcode_escribir(PCODE_FRECUENCIA_DE, 0x8000_0000)?;
                    m.cambiar(CDCLK_PLL_RAZON, 0xff, self.razon & 0xff);
                    m.escribir(CDCLK_PLL, PLL_ENCENDIDO);
                } else {
                    // Hasta DG1, ADL y RPL el PCU tiene que consentirlo.
                    if chip.pantalla <= 13 && chip.familia != Familia::Dg2 {
                        Self::permiso(m)?;
                    }
                    m.escribir(CDCLK_PLL, self.pll & 0xff);
                    m.escribir(CDCLK_PLL, self.pll & 0xff | PLL_ENCENDIDO);
                }
                m.esperar("el PLL del reloj de la pantalla no enganchó", CDCLK_PLL, PLL_FIJO, PLL_FIJO, 1_000)?;
                m.escribir(CDCLK_SQUASH, self.squash);
                m.escribir(CDCLK_CTL, self.ctl);
                m.asentar(CDCLK_CTL);
                if chip.es_atom9() {
                    m.pcode_escribir(PCODE_FRECUENCIA_DE, tension(chip, khz))
                } else if chip.pantalla <= 13 && chip.familia != Familia::Dg2 {
                    m.pcode_escribir(PCODE_CDCLK, tension(chip, khz))
                } else {
                    Ok(())
                }
            }
        }
    }
}

/// El reposo y la frecuencia de los motores.
pub struct Motores {
    /// Mínima, habitual y máxima, en pasos de 50/3 MHz.
    frecuencias: Option<(u32, u32, u32)>,
    perfil: Perfil,
}

impl Motores {
    pub fn nuevo(m: &Mmio, chip: &Chip) -> Motores {
        // Desde Xe2 la frecuencia la lleva el GuC.
        let frecuencias = (chip.graficos < 2000)
            .then(|| {
                let (minima, habitual, maxima) = if chip.graficos >= 1270 {
                    let v = m.leer(ESTADOS_RP_MTL);
                    let (maxima, minima) = (v & 0x1ff, v >> 16 & 0x1ff);
                    (minima, (minima + maxima) / 2, maxima)
                } else if chip.es_atom9() {
                    let v = m.leer(ESTADOS_RP_ATOM);
                    (v & 0xff, v >> 8 & 0xff, v >> 16 & 0xff)
                } else {
                    // En unidades de 50 MHz.
                    let v = m.leer(ESTADOS_RP);
                    ((v >> 16 & 0xff) * 3, (v >> 8 & 0xff) * 3, (v & 0xff) * 3)
                };
                (maxima != 0 && minima <= maxima).then_some((minima, habitual.clamp(minima, maxima), maxima))
            })
            .flatten();
        Motores { frecuencias, perfil: Perfil::Automatico }
    }

    /// Deja que los motores se apaguen solos cuando no tienen trabajo.
    pub fn reposar(&self, m: &Mmio, chip: &Chip, anillos: &[u32]) -> Result<(), Fallo> {
        if chip.graficos >= 1255 {
            return Ok(());
        }
        m.despierto(|| {
            let once = chip.graficos >= 1100;
            let espera = match chip.familia {
                _ if once => 54 << 16 | 85,
                Familia::Skylake => 108 << 16,
                _ => 54 << 16,
            };
            m.escribir(0xa09c, espera);
            if once {
                m.escribir(0xa0a0, 150);
            }
            m.escribir(0xa0a8, 125_000);
            m.escribir(0xa0ac, 25);
            for &base in anillos {
                m.escribir(base + 0x54, 10);
            }
            m.escribir(0xa0b0, 0);
            m.escribir(0xa0b8, if once { 50_000 } else { 37_500 });
            let histeresis = if once { 60 } else { 250 };
            m.escribir(0xa0c4, histeresis);
            m.escribir(0xa0c8, histeresis);
            m.escribir(RC_CONTROL, 1 << 31 | 1 << 18 | 1 << 27);
            // En Skylake el corte por bloques cuelga los GT3 y GT4.
            if chip.familia != Familia::Skylake {
                m.escribir(PG_ENABLE, 3);
            }
            Ok(())
        })
    }

    pub fn sin_reposo(&self, m: &Mmio, chip: &Chip) -> Result<(), Fallo> {
        if chip.graficos >= 1255 {
            return Ok(());
        }
        m.despierto(|| {
            m.escribir(RC_CONTROL, 0);
            m.escribir(PG_ENABLE, 0);
            Ok(())
        })
    }

    pub fn fijar_perfil(&mut self, m: &Mmio, perfil: Perfil) -> Result<(), Fallo> {
        let (minima, habitual, maxima) =
            self.frecuencias.ok_or_else(|| Fallo::no_soportado("cambiar la frecuencia de los motores en este chip"))?;
        let pedida = match perfil {
            Perfil::Ahorro => minima,
            Perfil::Automatico => habitual,
            Perfil::Rendimiento => maxima,
        };
        m.despierto(|| {
            // Sin ajuste automático: manda lo que se pide aquí.
            m.escribir(0xa024, 0);
            m.escribir(RPNSWREQ, pedida << 23);
            Ok(())
        })?;
        self.perfil = perfil;
        Ok(())
    }

    /// Lo que se vuelve a poner tras despertar o reiniciar.
    pub fn repetir(&mut self, m: &Mmio) -> Result<(), Fallo> {
        if self.frecuencias.is_some() { self.fijar_perfil(m, self.perfil) } else { Ok(()) }
    }

    pub fn medidas(&self, m: &Mmio, chip: &Chip) -> Medidas {
        let paso = if chip.graficos >= 1270 {
            m.leer(ESPEJO_MTL) & 0x1ff
        } else if chip.graficos >= 1200 {
            m.leer(RPSTAT1_G12) >> 11 & 0x1ff
        } else {
            m.leer(RPSTAT1) >> 23
        };
        // En kHz, como pide el servicio.
        let mut relojes = vec![(String::from("motores"), paso.saturating_mul(50_000) / 3)];
        if let Some(cdclk) = crate::pozos::reloj_pantalla_khz(m, chip) {
            relojes.push(("pantalla".to_string(), cdclk));
        }
        Medidas { relojes, ..Medidas::default() }
    }

    pub fn describir(&self) -> String {
        match self.frecuencias {
            Some((a, b, c)) => format!("motores a {}, {} o {} MHz; perfil {:?}", a * 50 / 3, b * 50 / 3, c * 50 / 3, self.perfil),
            None => String::from("la frecuencia de los motores no se maneja en este chip"),
        }
    }
}
