//! El chip: su identificación, el acceso a sus registros, la energía, el
//! reinicio en caliente, la EEPROM y lo que el aparato puede hacer (I-096).

use alloc::format;

use atheros_hal::acceso::Regs;
use controlador::{Causa, Fallo};
use controlador::espera::{self, pausa_ms, pausa_us};

use crate::eeprom::{self, Eeprom, MODO_A, MODO_B, MODO_G};
use crate::regs as r;

/// La generación de la MAC.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Gen {
    Ar5210,
    Ar5211,
    Ar5212,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Radio {
    Rf5110,
    Rf5111,
    Rf5112,
    Rf2413,
    Rf5413,
    Rf2316,
    Rf2317,
    Rf2425,
}

impl Radio {
    pub fn nombre(self) -> &'static str {
        match self {
            Radio::Rf5110 => "RF5110",
            Radio::Rf5111 => "RF5111",
            Radio::Rf5112 => "RF5112",
            Radio::Rf2413 => "RF2413",
            Radio::Rf5413 => "RF5413",
            Radio::Rf2316 => "RF2316",
            Radio::Rf2317 => "RF2317",
            Radio::Rf2425 => "RF2425",
        }
    }
}

pub const SREV_5211: u8 = 0x40;
pub const SREV_5212: u8 = 0x50;
pub const SREV_5212_V4: u8 = 0x54;
pub const SREV_5213A: u8 = 0x59;
pub const SREV_2413: u8 = 0x78;
pub const SREV_2414: u8 = 0x70;
pub const SREV_5424: u8 = 0x90;
pub const SREV_5413: u8 = 0xa4;
pub const SREV_2417: u8 = 0xf0;

pub const PHY_5212A: u16 = 0x42;
pub const PHY_5212B: u16 = 0x43;
const PHY_2413: u16 = 0x45;
const PHY_5413: u16 = 0x61;
const PHY_2425: u16 = 0x70;

pub const RAD_5112: u16 = 0x30;
pub const RAD_5112A: u16 = 0x35;
const RAD_5112B: u16 = 0x36;
const RAD_2112: u16 = 0x40;

const PLAZO_REGISTRO_US: u64 = 300_000;

/// Los rangos de frecuencias y modos que el aparato tiene.
#[derive(Default, Clone, Copy)]
pub struct Capacidad {
    pub dos_ghz: bool,
    /// Límites de 5 GHz; `(0, 0)` sin banda.
    pub cinco: (u16, u16),
    pub modo_g: bool,
    pub aes: bool,
    pub contadores_phy: bool,
}

pub struct Chip {
    pub r: Regs,
    pub ver: Gen,
    /// El registro de revisión: versión y revisión de la MAC.
    pub srev: u8,
    pub phy_rev: u16,
    pub radio: Radio,
    pub radio_5: u16,
    pub radio_2: u16,
    pub pcie: bool,
    pub ee: Eeprom,
    pub mac: [u8; 6],
    pub caps: Capacidad,
    /// Ciclos de la MAC por microsegundo en el modo actual.
    pub reloj: u32,
    pub banda_base: crate::phy::EstadoPhy,
    pub pot: crate::potencia::EstadoPotencia,
    pub pcu: crate::pcu::EstadoPcu,
    pub colas: crate::qcu::Colas,
}

/// Los `bits` bajos de `v`, al revés.
pub fn invertir(v: u32, bits: u32) -> u32 {
    (0..bits).fold(0, |r, i| r | (v >> i & 1) << (bits - 1 - i))
}

impl Chip {
    /// El registro que cambia de sitio entre el AR5210 y los demás.
    pub fn por_gen(&self, de_5210: u32, resto: u32) -> u32 {
        if self.ver == Gen::Ar5210 { de_5210 } else { resto }
    }

    /// La versión de la MAC (el nibble alto de la revisión).
    pub fn mac_version(&self) -> u8 {
        self.srev >> 4
    }

    /// Espera a que los bits `marca` tomen el valor `valor`.
    pub fn esperar(&mut self, que: &str, reg: u32, marca: u32, valor: u32) -> Result<(), Fallo> {
        self.r.esperar(que, reg, marca, valor, PLAZO_REGISTRO_US)
    }

    pub fn despertar_del_sueno(&mut self) -> Result<(), Fallo> {
        let sta = self.r.leer(r::STA_ID1) & !r::STA_ID1_PWR_SV;
        let mut dato = self.r.leer(r::SLEEP_CTL);
        if dato & 0xffc0_0000 != 0 {
            dato = 0;
        } else {
            dato &= !r::SLEEP_CTL_SLE;
        }
        self.r.escribir(r::SLEEP_CTL, dato | r::SLEEP_CTL_SLE_WAKE);
        pausa_us(15);
        for _ in 0..200 {
            if self.r.leer(r::PCICFG) & r::PCICFG_SPWR_DN == 0 {
                self.r.escribir(r::STA_ID1, sta);
                return Ok(());
            }
            pausa_us(50);
            self.r.escribir(r::SLEEP_CTL, dato | r::SLEEP_CTL_SLE_WAKE);
        }
        Err(Fallo::plazo("el chip no despertó"))
    }

    pub fn dormir(&mut self) {
        self.r.escribir(r::SLEEP_CTL, r::SLEEP_CTL_SLE_SLP);
        self.r.poner(r::STA_ID1, r::STA_ID1_PWR_SV);
    }

    fn reiniciar_partes(&mut self, val: u32) -> Result<(), Fallo> {
        self.r.leer(r::RXDP);
        self.r.escribir(r::RESET_CTL, val);
        pausa_us(15);
        let mut marca = if val != 0 { val } else { !0 };
        let mut esperado = val;
        let quedan = if self.ver == Gen::Ar5210 {
            r::RESET_CTL_PCU | r::RESET_CTL_DMA | r::RESET_CTL_MAC | r::RESET_CTL_PHY
        } else {
            r::RESET_CTL_PCU | r::RESET_CTL_BASEBAND
        };
        marca &= quedan;
        esperado &= quedan;
        self.esperar("el reinicio del chip", r::RESET_CTL, marca, esperado)?;
        if val & r::RESET_CTL_PCU == 0 {
            self.r.escribir(r::CFG, r::INIT_CFG);
        }
        Ok(())
    }

    /// Reinicio en caliente. Con canal, deja además elegidos el modo y el
    /// reloj de la banda base.
    pub fn despertar(&mut self, canal: Option<(u16, usize)>) -> Result<(), Fallo> {
        self.despertar_del_sueno()?;
        let bus = if self.pcie { 0 } else { r::RESET_CTL_PCI };
        if self.ver == Gen::Ar5210 {
            self.reiniciar_partes(
                r::RESET_CTL_PCU | r::RESET_CTL_MAC | r::RESET_CTL_DMA | r::RESET_CTL_PHY | r::RESET_CTL_PCI,
            )?;
            pausa_ms(2);
        } else {
            self.reiniciar_partes(r::RESET_CTL_PCU | r::RESET_CTL_BASEBAND | bus)?;
        }
        self.despertar_del_sueno()?;
        self.reiniciar_partes(0)?;
        let Some((mhz, modo_radio)) = canal else {
            return Ok(());
        };
        if self.ver == Gen::Ar5210 {
            return Ok(());
        }
        let (mut modo, mut reloj) = if self.es_rf5112_o_posterior() {
            (r::PHY_MODE_RAD_RF5112, r::PHY_PLL_RF5112)
        } else {
            (r::PHY_MODE_RAD_RF5111, r::PHY_PLL_RF5111)
        };
        if mhz < 4000 {
            modo |= r::PHY_MODE_FREQ_2GHZ;
            reloj |= if self.ver == Gen::Ar5211 { r::PHY_PLL_44MHZ_5211 } else { r::PHY_PLL_44MHZ_5212 };
            modo |= if modo_radio == MODO_B {
                r::PHY_MODE_MOD_CCK
            } else if self.ver == Gen::Ar5211 {
                r::PHY_MODE_MOD_OFDM
            } else {
                r::PHY_MODE_MOD_DYN
            };
        } else {
            modo |= r::PHY_MODE_FREQ_5GHZ | r::PHY_MODE_MOD_OFDM;
            reloj = if self.radio == Radio::Rf5413 {
                r::PHY_PLL_40MHZ_5413
            } else {
                reloj | if self.ver == Gen::Ar5211 { r::PHY_PLL_40MHZ_5211 } else { r::PHY_PLL_40MHZ_5212 }
            };
        }
        if self.r.leer(r::PHY_PLL) != reloj {
            self.r.escribir(r::PHY_PLL, reloj);
            pausa_us(300);
        }
        self.r.escribir(r::PHY_MODE, modo);
        self.r.escribir(r::PHY_TURBO, 0);
        Ok(())
    }

    fn es_rf5112_o_posterior(&self) -> bool {
        !matches!(self.radio, Radio::Rf5110 | Radio::Rf5111)
    }

    /// Lee qué radio hay en la banda pedida.
    fn revision_de_radio(&mut self, cinco: bool) -> u16 {
        let banda = if cinco { r::PHY_SHIFT_5GHZ } else { r::PHY_SHIFT_2GHZ };
        self.r.escribir(phy(0), banda);
        pausa_ms(2);
        self.r.escribir(phy(0x34), 0x0000_1c16);
        for _ in 0..8 {
            self.r.escribir(phy(0x20), 0x0001_0000);
        }
        let rev = if self.ver == Gen::Ar5210 {
            invertir(self.r.leer(phy(256)) >> 28 & 0xf, 4) + 1
        } else {
            let v = self.r.leer(phy(0x100)) >> 24 & 0xff;
            invertir((v & 0xf0) >> 4 | (v & 0x0f) << 4, 8)
        };
        self.r.escribir(phy(0), r::PHY_SHIFT_5GHZ);
        rev as u16
    }

    fn identificar_radio(&mut self) -> Result<(), Fallo> {
        self.radio_5 = self.revision_de_radio(true);
        let version = self.mac_version();
        let es_2425 = version == 0xe || version == 0xf;
        let (radio, segunda) = match self.radio_5 & 0xf0 {
            0x10 => (Radio::Rf5111, true),
            0x30 | 0x40 => (Radio::Rf5112, true),
            0x50 => (Radio::Rf2413, false),
            0x60 => (Radio::Rf5413, false),
            0x70 => (Radio::Rf2316, false),
            0x80 => (Radio::Rf2317, false),
            0xa0 => (if es_2425 { Radio::Rf2425 } else { Radio::Rf5413 }, false),
            _ if self.ver == Gen::Ar5210 => (Radio::Rf5110, false),
            _ if self.ver == Gen::Ar5211 => (Radio::Rf5111, false),
            _ if es_2425 || self.phy_rev == PHY_2425 => {
                self.radio_5 = 0xa2;
                (Radio::Rf2425, false)
            }
            _ if self.srev == SREV_5213A && self.phy_rev == PHY_5212B => {
                self.radio_5 = RAD_5112B;
                (Radio::Rf5112, false)
            }
            _ if version == 0xb || version == 0x8 => (Radio::Rf2316, false),
            _ if version == 0xa || self.phy_rev == PHY_5413 => (Radio::Rf5413, false),
            _ if version == 0x7 || self.phy_rev == PHY_2413 => (Radio::Rf2413, false),
            _ => {
                return Err(Fallo::no_soportado(&format!("una radio {:#04x} desconocida", self.radio_5)));
            }
        };
        self.radio = radio;
        if segunda {
            self.radio_2 = self.revision_de_radio(false);
        }
        Ok(())
    }

    /// La comprobación de encendido: que un registro de la MAC y uno de la
    /// banda base guarden lo que se les escribe.
    fn autocomprobar(&mut self) -> Result<(), Fallo> {
        for reg in [r::STA_ID0, phy(8)] {
            let antes = self.r.leer(reg);
            let casos = (0u32..256).map(|i| (i << 16 | i, 0x0039_080f));
            let fijos = [0x5555_5555, 0xaaaa_aaaa, 0x6666_6666, 0x9999_9999].map(|p| (p, 0x003b_080f));
            for (patron, despues) in casos.chain(fijos) {
                self.r.escribir(reg, patron);
                let leido = self.r.leer(reg);
                if leido != patron {
                    return Err(Fallo::nuevo(
                        Causa::Protocolo,
                        format!("el registro {:#06x} devolvió {:#010x} en vez de {:#010x}", reg, leido, patron),
                    ));
                }
                self.r.escribir(reg, despues);
            }
            self.r.escribir(reg, antes);
        }
        Ok(())
    }

    fn ajustar_pcie(&mut self) {
        const ANTES: [u32; 4] = [0x9248_fc00, 0x2492_4924, 0x2800_0039, 0x5316_0824];
        const DESPUES: [u32; 4] = [0x001d_efff, 0x1aaa_be40, 0xbe10_5554, 0x000e_3007];
        for v in ANTES {
            self.r.escribir(r::PCIE_SERDES, v);
        }
        self.r.escribir(r::PCIE_SERDES, if self.ee.serdes { 0xe598_0579 } else { 0xf680_0579 });
        for v in DESPUES {
            self.r.escribir(r::PCIE_SERDES, v);
        }
        self.r.escribir(r::PCIE_SERDES_RESET, 0);
        pausa_ms(1);
    }

    /// Lee una palabra de la EEPROM.
    pub fn eeprom_leer(&mut self, desde: u16) -> Result<u16, Fallo> {
        if self.ver == Gen::Ar5210 {
            self.r.poner(r::PCICFG, r::PCICFG_EEAE);
            self.r.leer(r::EEPROM_BASE + 4 * u32::from(desde));
        } else {
            self.r.escribir(r::EEPROM_BASE, u32::from(desde));
            self.r.poner(r::EEPROM_CMD, r::EEPROM_CMD_READ);
        }
        let estado = self.por_gen(r::EEPROM_STAT_5210, r::EEPROM_STAT_5211);
        let dato = self.por_gen(r::EEPROM_DATA_5210, r::EEPROM_DATA_5211);
        let mut visto = 0;
        if !espera::hasta(PLAZO_REGISTRO_US, || {
            visto = self.r.leer(estado);
            visto & r::EEPROM_STAT_RDDONE != 0
        }) {
            return Err(Fallo::plazo("la EEPROM no contestó"));
        }
        if visto & r::EEPROM_STAT_RDERR != 0 {
            return Err(Fallo::protocolo("la EEPROM no se dejó leer"));
        }
        Ok(self.r.leer(dato) as u16)
    }

    /// Identifica el aparato, lo comprueba y lee su EEPROM.
    pub fn atar(regs: Regs, pcie: bool) -> Result<Chip, Fallo> {
        let mut c = Chip {
            r: regs,
            ver: Gen::Ar5212,
            srev: 0,
            phy_rev: 0,
            radio: Radio::Rf5112,
            radio_5: 0,
            radio_2: 0,
            pcie,
            ee: Eeprom::default(),
            mac: [0; 6],
            caps: Capacidad::default(),
            reloj: 40,
            banda_base: Default::default(),
            pot: Default::default(),
            pcu: Default::default(),
            colas: Default::default(),
        };
        let srev = c.r.leer(r::SREV);
        if srev == u32::MAX {
            return Err(Fallo::ausente("el chip no responde"));
        }
        c.srev = srev as u8;
        c.ver = match c.srev {
            0..=0x0f => Gen::Ar5210,
            0x10..=0x4f => Gen::Ar5211,
            _ => Gen::Ar5212,
        };
        if (0xc0..0xe0).contains(&c.srev) {
            return Err(Fallo::no_soportado("un AR5416 o posterior, que es de la familia ath9k"));
        }
        c.despertar(None)?;
        c.phy_rev = c.r.leer(r::PHY_CHIP_ID) as u16;
        c.identificar_radio()?;
        c.autocomprobar()?;
        if c.srev >= SREV_5213A {
            c.r.poner(r::PCICFG, r::PCICFG_RETRY_FIX);
        }

        let solo_cabecera = c.ver == Gen::Ar5210;
        let es_2425 = c.mac_version() == 0xe;
        let ee = Eeprom::leer(&mut |o| c.eeprom_leer(o), solo_cabecera, es_2425)?;
        c.ee = ee;
        c.mac = eeprom::mac(&mut |o| c.eeprom_leer(o))?;
        if c.pcie && c.ver == Gen::Ar5212 {
            c.ajustar_pcie();
        }
        c.capacidades()?;
        if c.srev >= SREV_2414 {
            c.r.poner(r::MISC_MODE, r::MISC_MODE_COMBINED_MIC);
        }
        Ok(c)
    }

    fn capacidades(&mut self) -> Result<(), Fallo> {
        let (a, b, g) = (self.ee.tiene(MODO_A), self.ee.tiene(MODO_B), self.ee.tiene(MODO_G));
        let mut caps = Capacidad::default();
        if self.ver == Gen::Ar5210 {
            caps.cinco = (5120, 5430);
        } else {
            // Los radios 2112 son solo de 2 GHz.
            if a && self.radio_5 & 0xf0 != RAD_2112 {
                // 4,9 GHz solo lo permite el dominio japonés 0xfe.
                caps.cinco = (if self.ee.dominio == 0xfe { 4920 } else { 5005 }, 6100);
            }
            caps.modo_g = g && self.ver != Gen::Ar5211;
            caps.dos_ghz = b || caps.modo_g;
        }
        if !caps.dos_ghz && caps.cinco == (0, 0) {
            return Err(Fallo::no_soportado("la EEPROM no declara ninguna banda"));
        }
        caps.aes = self.srev >= SREV_5212_V4 && (self.ee.version < eeprom::V5_0 || self.ee.misc5 >> 1 & 1 == 0);
        caps.contadores_phy = self.srev >= SREV_5213A;
        self.caps = caps;
        Ok(())
    }

    /// El modo en que se sintoniza un canal.
    pub fn modo_de(&self, mhz: u16) -> usize {
        if mhz >= 4000 {
            MODO_A
        } else if self.caps.modo_g {
            MODO_G
        } else {
            MODO_B
        }
    }

}

/// El registro `n` de la banda base.
pub const fn phy(n: u32) -> u32 {
    0x9800 + (n << 2)
}
