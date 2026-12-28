//! Qué conectores tiene la máquina (según el VBT), si hay algo enchufado en
//! cada uno y cómo se habla con lo que haya.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::tipos::TipoConector;
use controlador::{Causa, Fallo};
use intel_pantalla::aux::{self, CanalAux, RelojAux};
use intel_pantalla::gmbus::{GMBUS0_CHIP, GMBUS0_PCH, GMBUS0_VLV, Gmbus, gpio_gen4, pin};
use intel_pantalla::mipi;
use intel_pantalla::vbt::{Hijo, Pines, Vbt};
use pantalla::canal_aux::DdcPorAux;
use pantalla::ddc;

use crate::chip::{Arquitectura, Chip, Plataforma};
use crate::pantalla::dsi;
use crate::mmio::Mmio;
use crate::pantalla::sdvo::{self, Sdvo};

// Registros de los puertos (sin la base de pantalla).
pub const ADPA: usize = 0x6_1100;
pub const LVDS: usize = 0x6_1180;
pub const SDVOB: usize = 0x6_1140;
pub const SDVOC: usize = 0x6_1160;
pub const CHV_HDMID: usize = 0x6_116c;
pub const DP_A: usize = 0x6_4000;
pub const DP_B: usize = 0x6_4100;
pub const DP_C: usize = 0x6_4200;
pub const DP_D: usize = 0x6_4300;
pub const PCH_ADPA: usize = 0xe_1100;
pub const PCH_LVDS: usize = 0xe_1180;
pub const PCH_HDMIB: usize = 0xe_1140;
pub const PCH_HDMIC: usize = 0xe_1150;
pub const PCH_HDMID: usize = 0xe_1160;
pub const PCH_DP_B: usize = 0xe_4100;
pub const PCH_DP_C: usize = 0xe_4200;
pub const PCH_DP_D: usize = 0xe_4300;
pub const DDI_BUF_CTL: usize = 0x6_4000;

const PORT_HOTPLUG_EN: usize = 0x6_1110;
const PORT_HOTPLUG_STAT: usize = 0x6_1114;
const SDEISR: usize = 0xc_4000;
const PCH_PORT_HOTPLUG: usize = 0xc_4030;
const PCH_RAWCLK_FREQ: usize = 0xc_6204;
const LCPLL_CTL: usize = 0x13_0040;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Crt,
    Lvds,
    Edp,
    /// DisplayPort, HDMI/DVI, o las dos cosas por el mismo puerto.
    Digital,
    /// Un codificador SDVO externo.
    Sdvo,
    /// Un panel MIPI DSI (Valleyview y Cherryview).
    Dsi,
}

#[derive(Clone, Debug)]
pub struct Salida {
    pub clase: Clase,
    /// 0 = A, 1 = B…
    pub letra: u8,
    /// El registro del puerto HDMI o analógico (o DDI_BUF_CTL).
    pub registro: usize,
    /// El registro del puerto DisplayPort, donde no hay DDI.
    pub registro_dp: usize,
    /// Par de GMBUS para DDC.
    pub par: Option<u8>,
    pub aux: Option<u8>,
    pub dp: bool,
    pub tmds: bool,
    pub hdmi: bool,
    pub carriles_invertidos: bool,
    /// Índice de la tabla de ajuste del adaptador HDMI (VBT).
    pub nivel_hdmi: u8,
    /// La dirección I²C de 7 bits de un codificador SDVO y las salidas que dice tener.
    pub sdvo_dir: u8,
    pub sdvo_salidas: u16,
}

impl Salida {
    pub fn tipo(&self) -> TipoConector {
        match self.clase {
            Clase::Crt => TipoConector::Vga,
            Clase::Lvds => TipoConector::Lvds,
            Clase::Edp => TipoConector::Edp,
            Clase::Dsi => TipoConector::Dsi,
            Clase::Sdvo => match sdvo::elegir(self.sdvo_salidas) {
                Some(s) if s & sdvo::TMDS != 0 => TipoConector::Dvi,
                Some(s) if s & sdvo::RGB != 0 => TipoConector::Vga,
                Some(_) => TipoConector::Lvds,
                None => TipoConector::Otro,
            },
            Clase::Digital if self.dp => TipoConector::DisplayPort,
            Clase::Digital if self.hdmi => TipoConector::Hdmi,
            Clase::Digital => TipoConector::Dvi,
        }
    }

    pub fn interna(&self) -> bool {
        matches!(self.clase, Clase::Lvds | Clase::Edp | Clase::Dsi)
    }

    fn nueva(clase: Clase, letra: u8, registro: usize) -> Salida {
        Salida {
            clase,
            letra,
            registro,
            registro_dp: 0,
            par: None,
            aux: None,
            dp: false,
            tmds: false,
            hdmi: false,
            carriles_invertidos: false,
            nivel_hdmi: 0,
            sdvo_dir: 0,
            sdvo_salidas: 0,
        }
    }
}

/// El par de GMBUS habitual de un puerto digital cuando el VBT no lo dice.
fn par_de_puerto(chip: &Chip, letra: u8) -> Option<u8> {
    match letra {
        1 => Some(pin::PUERTO_B),
        2 => Some(pin::PUERTO_C),
        3 if chip.plataforma == Plataforma::Cherryview => Some(pin::PUERTO_D_CHV),
        3 => Some(pin::PUERTO_D),
        _ => None,
    }
}

fn registros_de(chip: &Chip, letra: u8) -> Option<(usize, usize)> {
    Some(match (chip.arquitectura(), letra) {
        (Arquitectura::Gmch, 1) => (SDVOB, DP_B),
        (Arquitectura::Gmch, 2) => (SDVOC, DP_C),
        (Arquitectura::Gmch, 3) if chip.plataforma == Plataforma::Cherryview => (CHV_HDMID, DP_D),
        // G4x tiene DisplayPort D, que comparte HDMI con C.
        (Arquitectura::Gmch, 3) if chip.plataforma == Plataforma::G4x => (0, DP_D),
        (Arquitectura::Pch, 1) => (PCH_HDMIB, PCH_DP_B),
        (Arquitectura::Pch, 2) => (PCH_HDMIC, PCH_DP_C),
        (Arquitectura::Pch, 3) => (PCH_HDMID, PCH_DP_D),
        (Arquitectura::Ddi, 0..=4) => {
            let r = DDI_BUF_CTL + 0x100 * usize::from(letra);
            (r, r)
        }
        _ => return None,
    })
}

fn tiene_dp(chip: &Chip) -> bool {
    !matches!(chip.plataforma, Plataforma::I965)
}

fn de_hijo(chip: &Chip, h: &Hijo) -> Option<Salida> {
    if h.es_dsi() {
        // Solo en los Atom, y por los puertos A y C.
        let letra = match h.puerto_dvo {
            mipi::PUERTO_DVO_A => 0,
            mipi::PUERTO_DVO_C => 2,
            _ => return None,
        };
        return chip.atom().then(|| Salida::nueva(Clase::Dsi, letra, dsi::puerto(letra)));
    }
    if h.es_lvds() {
        let registro = if chip.arquitectura() == Arquitectura::Pch { PCH_LVDS } else { LVDS };
        if chip.arquitectura() == Arquitectura::Ddi {
            return None;
        }
        let mut s = Salida::nueva(Clase::Lvds, 0, registro);
        s.par = Some(pin::PANEL);
        return Some(s);
    }
    let letra = h.letra()?;
    let pines = Pines::Directo;
    let edp = h.es_edp();
    if h.es_sdvo() && chip.arquitectura() != Arquitectura::Ddi {
        let mut s = Salida::nueva(Clase::Sdvo, letra, if chip.arquitectura() == Arquitectura::Pch { PCH_HDMIB } else if letra == 1 { SDVOB } else { SDVOC });
        s.par = pines.gmbus(h.pin_i2c).or(pines.gmbus(h.pin_ddc));
        s.sdvo_dir = h.esclavo >> 1;
        return Some(s);
    }
    let (registro, registro_dp) = if letra == 0 {
        if !edp {
            return None;
        }
        (DP_A, DP_A)
    } else {
        registros_de(chip, letra)?
    };
    let mut s = Salida::nueva(if edp { Clase::Edp } else { Clase::Digital }, letra, registro);
    s.registro_dp = registro_dp;
    s.dp = h.es_dp() && tiene_dp(chip);
    s.tmds = h.es_dvi() && registro != 0 && !edp;
    s.hdmi = h.es_hdmi() && s.tmds;
    s.carriles_invertidos = h.carriles_invertidos;
    s.nivel_hdmi = h.nivel_hdmi;
    if s.tmds {
        s.par = pines.gmbus(h.pin_ddc).or(par_de_puerto(chip, letra));
    }
    if s.dp {
        s.aux = pines.aux(h.aux).or(Some(letra));
    }
    (s.dp || s.tmds).then_some(s)
}

/// La lista de salidas, siempre en el mismo orden. Sin VBT se suponen las
/// habituales de la plataforma.
pub fn construir(chip: &Chip, regs: &Mmio, vbt: Option<&Vbt>) -> Vec<Salida> {
    let mut lista = Vec::new();
    let atom = chip.atom();
    let crt = chip.plataforma != Plataforma::Cherryview && vbt.is_none_or(|v| v.generales.crt);
    if crt {
        let registro = if chip.arquitectura() == Arquitectura::Gmch { ADPA } else { PCH_ADPA };
        // En Haswell y Broadwell el VGA cuelga del puerto E por FDI.
        let mut s = Salida::nueva(Clase::Crt, 4, registro);
        s.par = Some(vbt.and_then(|v| v.pin_crt).unwrap_or(pin::VGA));
        lista.push(s);
    }
    if let Some(v) = vbt
        && !v.hijos.is_empty()
    {
        for h in &v.hijos {
            if h.es_crt() {
                continue;
            }
            let Some(s) = de_hijo(chip, h) else { continue };
            if !lista.iter().any(|x: &Salida| x.letra == s.letra && x.clase == s.clase) {
                lista.push(s);
            }
        }
    }
    // Un panel LVDS que el VBT no lista pero el chip detectó.
    if !lista.iter().any(Salida::interna) && !atom && chip.arquitectura() != Arquitectura::Ddi {
        let registro = if chip.arquitectura() == Arquitectura::Pch { PCH_LVDS } else { LVDS };
        let detectado = if chip.arquitectura() == Arquitectura::Pch { 1 << 1 } else { 1 << 31 };
        if regs.leer(registro) & detectado != 0 {
            let mut s = Salida::nueva(Clase::Lvds, 0, registro);
            s.par = Some(pin::PANEL);
            lista.push(s);
        }
    }
    if vbt.is_none_or(|v| v.hijos.is_empty()) {
        for letra in 1..=3u8 {
            let Some((registro, registro_dp)) = registros_de(chip, letra) else { continue };
            if registro == 0 {
                continue;
            }
            let mut s = Salida::nueva(Clase::Digital, letra, registro);
            s.registro_dp = registro_dp;
            s.tmds = true;
            s.hdmi = true;
            s.par = par_de_puerto(chip, letra);
            lista.push(s);
        }
    }
    lista
}

/// Lo que hace falta para hablar con los monitores.
pub struct Cables {
    pub gmbus: usize,
    rawclk_khz: u32,
    cdclk_khz: u32,
    arquitectura: Arquitectura,
    atom: bool,
    plataforma: Plataforma,
}

impl Cables {
    pub fn nuevos(chip: &Chip, regs: &Mmio) -> Cables {
        let arquitectura = chip.arquitectura();
        let gmbus = match arquitectura {
            Arquitectura::Gmch if chip.atom() => GMBUS0_VLV,
            Arquitectura::Gmch => GMBUS0_CHIP,
            _ => GMBUS0_PCH,
        };
        let rawclk_khz = match arquitectura {
            Arquitectura::Gmch => 0,
            _ => (regs.gt_leer(PCH_RAWCLK_FREQ) & 0x3ff) * 1000,
        };
        let cdclk_khz = match chip.plataforma {
            Plataforma::Ironlake => 450_000,
            Plataforma::SandyBridge | Plataforma::IvyBridge => 400_000,
            Plataforma::Haswell => {
                if regs.gt_leer(LCPLL_CTL) & (3 << 26) == 0 { 450_000 } else { 540_000 }
            }
            Plataforma::Broadwell => match regs.gt_leer(LCPLL_CTL) >> 26 & 3 {
                0 => 450_000,
                1 => 540_000,
                2 => 337_500,
                _ => 675_000,
            },
            _ => 0,
        };
        // Que las patillas de conexión en caliente estén atendidas.
        match arquitectura {
            Arquitectura::Gmch => regs.cambiar(PORT_HOTPLUG_EN, 0, 1 << 29 | 1 << 28 | 1 << 27),
            _ => {
                // Los estados guardados se borran escribiendo uno: no se tocan.
                let v = regs.gt_leer(PCH_PORT_HOTPLUG) & !0x0303_0303;
                regs.gt_escribir(PCH_PORT_HOTPLUG, v | 1 << 4 | 1 << 12 | 1 << 20);
            }
        }
        Cables { gmbus, rawclk_khz, cdclk_khz, arquitectura, atom: chip.atom(), plataforma: chip.plataforma }
    }

    pub fn gmbus<'a>(&self, regs: &'a Mmio, par: u8) -> Gmbus<'a> {
        Gmbus { regs: regs.crudos(), base: self.gmbus, par, gpio: gpio_gen4(self.gmbus, par) }
    }

    /// El divisor del reloj del canal AUX del DDI A.
    pub fn divisor_aux_a(&self) -> u32 {
        (self.cdclk_khz + 1000) / 2000
    }

    /// El codificador SDVO de una salida.
    pub fn sdvo<'a>(&self, regs: &'a Mmio, s: &Salida) -> Option<Sdvo<'a>> {
        let par = s.par.filter(|_| s.clase == Clase::Sdvo)?;
        Some(Sdvo { bus: self.gmbus(regs, par), direccion: s.sdvo_dir })
    }

    pub fn aux<'a>(&self, regs: &'a Mmio, canal: u8) -> CanalAux<'a> {
        let ctl = match self.arquitectura {
            Arquitectura::Gmch if self.atom => aux::ctl_vlv(canal),
            Arquitectura::Gmch => aux::ctl_ddi(canal),
            _ => aux::ctl_pch(canal),
        };
        // El divisor deja el bit a 2 MHz. En el chip sin PCH sale de un reloj
        // que no se sabe leer aquí: vale el que puso el firmware.
        let previo = regs.crudos().leer32(ctl) & 0x7ff;
        let (primero, segundo) = match self.arquitectura {
            Arquitectura::Gmch if previo != 0 => (previo, 0),
            Arquitectura::Gmch if self.atom => (100, 0),
            Arquitectura::Gmch => (133, 100),
            _ if canal == 0 => ((self.cdclk_khz + 1000) / 2000, 0),
            _ => {
                let d = (self.rawclk_khz + 1000) / 2000;
                (d, if self.plataforma == Plataforma::Haswell && d == 63 { 72 } else { 0 })
            }
        };
        let reloj = RelojAux::Divisor { primero, segundo, plazo_600: self.plataforma == Plataforma::Broadwell };
        CanalAux { regs: regs.crudos(), ctl, reloj }
    }

    /// Si hay algo en el conector, sin leer su EDID.
    pub fn conectada(&self, regs: &Mmio, s: &Salida) -> bool {
        match s.clase {
            Clase::Lvds | Clase::Edp | Clase::Dsi => true,
            Clase::Crt => {
                let Some(par) = s.par else { return false };
                let mut byte = [0u8; 1];
                ddc::hablar(&mut self.gmbus(regs, par), 0x50, &[0], &mut byte).is_ok()
            }
            Clase::Sdvo => self.sdvo(regs, s).and_then(|mut d| d.conectadas().ok()).is_some_and(|c| c & s.sdvo_salidas != 0),
            Clase::Digital => {
                let bit = match self.arquitectura {
                    Arquitectura::Gmch => match s.letra {
                        1 => 1 << 29,
                        2 => 1 << 28,
                        3 => 1 << 27,
                        _ => 0,
                    },
                    // IBX (Ironlake) numera distinto que CPT y LPT.
                    _ if self.plataforma == Plataforma::Ironlake => match s.letra {
                        1 => 1 << 8,
                        2 => 1 << 9,
                        3 => 1 << 10,
                        _ => 0,
                    },
                    _ => match s.letra {
                        1 => 1 << 21,
                        2 => 1 << 22,
                        3 => 1 << 23,
                        _ => 0,
                    },
                };
                let registro = if self.arquitectura == Arquitectura::Gmch { PORT_HOTPLUG_STAT } else { SDEISR };
                let v = if self.arquitectura == Arquitectura::Gmch { regs.leer(registro) } else { regs.gt_leer(registro) };
                v & bit != 0
            }
        }
    }

    /// El EDID por el camino que corresponda: AUX si es DisplayPort, y si no
    /// contesta (un adaptador a HDMI o DVI) o no lo es, por I²C. Da también si
    /// fue por AUX.
    pub fn edid(&self, regs: &Mmio, s: &Salida) -> Result<(Vec<u8>, bool), Fallo> {
        if s.clase == Clase::Sdvo {
            let mut d = self.sdvo(regs, s).ok_or_else(|| Fallo::nuevo(Causa::Ausente, "el VBT no dice por dónde se manda al SDVO"))?;
            return Ok((d.edid()?, false));
        }
        let mut fallo = None;
        if s.dp
            && let Some(canal) = s.aux
        {
            let mut aux = self.aux(regs, canal);
            match ddc::leer_edid(&mut DdcPorAux(&mut aux)) {
                Ok(e) => return Ok((e, true)),
                Err(f) => fallo = Some(f),
            }
        }
        if s.tmds || matches!(s.clase, Clase::Crt | Clase::Lvds) {
            let par = s.par.ok_or_else(|| Fallo::nuevo(Causa::Ausente, "el VBT no dice por qué pines va su DDC"))?;
            match ddc::leer_edid(&mut self.gmbus(regs, par)) {
                Ok(e) => return Ok((e, false)),
                Err(f) => {
                    let antes = fallo.map_or_else(Default::default, |a: Fallo| format!("por AUX: {}; ", a.texto));
                    return Err(Fallo::nuevo(f.causa, format!("{}por I²C (pines {}): {}", antes, par, f.texto)));
                }
            }
        }
        Err(fallo.unwrap_or_else(|| Fallo::no_soportado("leer el EDID de este conector")))
    }
}
