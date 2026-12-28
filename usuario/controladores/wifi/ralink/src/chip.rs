//! Identificar un RT2800, subirle su firmware y dejar el MAC, el BBP y la radio
//! como los quiere antes de sintonizar.

use alloc::boxed::Box;
use alloc::format;

use controlador::{Fallo, espera};
use mediatek_wifi::registros::{Bus, esperar, hubo};
use mediatek_wifi::tablas::escribir_bytes;

use crate::acceso::*;
use crate::eeprom::{self, Eeprom};
use crate::medio::Medio;
use crate::regs as r;
use crate::tablas as t;

pub const RT2860: u16 = 0x2860;
pub const RT2872: u16 = 0x2872;
pub const RT3070: u16 = 0x3070;
pub const RT3071: u16 = 0x3071;
pub const RT3090: u16 = 0x3090;
pub const RT3290: u16 = 0x3290;
pub const RT3390: u16 = 0x3390;
pub const RT3572: u16 = 0x3572;
pub const RT3593: u16 = 0x3593;
pub const RT5390: u16 = 0x5390;
pub const RT5392: u16 = 0x5392;
pub const RT5592: u16 = 0x5592;

// Radios.
pub const RF2820: u16 = 0x1;
pub const RF2850: u16 = 0x2;
pub const RF2720: u16 = 0x3;
pub const RF2750: u16 = 0x4;
pub const RF3020: u16 = 0x5;
pub const RF2020: u16 = 0x6;
pub const RF3021: u16 = 0x7;
pub const RF3022: u16 = 0x8;
pub const RF3052: u16 = 0x9;
pub const RF3053: u16 = 0xd;
pub const RF3320: u16 = 0xb;
pub const RF5592: u16 = 0xf;
pub const RF3070: u16 = 0x3070;
pub const RF3290: u16 = 0x3290;
pub const RF5360: u16 = 0x5360;
pub const RF5362: u16 = 0x5362;
pub const RF5370: u16 = 0x5370;
pub const RF5372: u16 = 0x5372;
pub const RF5390: u16 = 0x5390;
pub const RF5392: u16 = 0x5392;

pub struct Chip {
    pub m: Box<dyn Medio>,
    pub rt: u16,
    pub rev: u16,
    pub rf: u16,
    pub ee: Eeprom,
    /// Cadenas de recepción y de envío.
    pub rx: u8,
    pub tx: u8,
    /// La calibración del filtro de recepción en 20 y 40 MHz.
    pub filtro: [u8; 2],
    /// Los valores de BBP 25 y 26 que usa la radio 3052 en 2,4 GHz.
    pub bbp25_26: [u8; 2],
}

/// Espera a que el chip conteste en su registro de identificación.
fn esperar_registros(m: &mut dyn Medio, csr0: u32) -> Result<u32, Fallo> {
    let mut v = 0;
    if !espera::hasta(1_000_000, || {
        v = m.leer(csr0);
        v != 0 && v != u32::MAX
    }) {
        return Err(Fallo::plazo(&format!("que el chip conteste (MAC_CSR0 {:#010x})", v)));
    }
    Ok(v)
}

fn esperar_dma(m: &mut dyn Medio) -> Result<(), Fallo> {
    esperar(m, "que se calme el DMA", 1_000_000, r::WPDMA_GLO_CFG, r::WPDMA_TX_BUSY | r::WPDMA_RX_BUSY, 0).map(|_| ())
}

fn parar_dma(m: &mut dyn Medio) {
    let v = m.leer(r::WPDMA_GLO_CFG);
    m.escribir(r::WPDMA_GLO_CFG, v & !(r::WPDMA_TX_EN | r::WPDMA_TX_BUSY | r::WPDMA_RX_EN | r::WPDMA_RX_BUSY) | r::WPDMA_TX_WRITEBACK_DONE);
}

/// El CRC-CCITT (reflejado, semilla 0xffff) con que acaba cada bloque del firmware.
fn crc(datos: &[u8]) -> u16 {
    datos.iter().fold(0xffff, |c, &b| {
        (0..8).fold(c ^ u16::from(b), |c, _| if c & 1 != 0 { c >> 1 ^ 0x8408 } else { c >> 1 })
    })
}

/// Comprueba el archivo y devuelve la parte que corresponde a este chip.
pub fn parte_del_firmware(datos: &[u8], rt: u16, usb: bool) -> Result<&[u8], Fallo> {
    let bloque = if usb || rt == RT3290 { 4096 } else { 8192 };
    if datos.is_empty() || datos.len() % bloque != 0 {
        return Err(Fallo::protocolo(format!("el firmware mide {} bytes; se esperaba un múltiplo de {}", datos.len(), bloque)));
    }
    for (i, b) in datos.chunks(bloque).enumerate() {
        // Los dos últimos bytes son el CRC, con sus bytes al revés.
        let (cuerpo, fin) = b.split_at(bloque - 2);
        if crc(cuerpo).swap_bytes() != u16::from_be_bytes([fin[0], fin[1]]) {
            return Err(Fallo::protocolo(format!("el bloque {} del firmware está dañado (CRC)", i)));
        }
    }
    // Los USB nuevos usan el segundo bloque de 4 KiB.
    let desde = if usb && !matches!(rt, RT2860 | RT2872 | RT3070) { 4096 } else { 0 };
    let largo = if usb || rt == RT3290 { 4096 } else { 8192 };
    datos.get(desde..desde + largo).ok_or_else(|| Fallo::protocolo("el firmware no trae la parte de este chip"))
}

impl Chip {
    /// Identifica el chip y lee su memoria de fábrica. `pci_3290`: la tarjeta
    /// RT3290 tiene su identificación en otro registro.
    pub fn identificar(mut m: Box<dyn Medio>, pci_3290: bool) -> Result<Chip, Fallo> {
        let csr0 = if pci_3290 { r::MAC_CSR0_3290 } else { r::MAC_CSR0 };
        let v = esperar_registros(&mut *m, csr0)?;
        let (rt, rev) = ((v >> 16) as u16, v as u16);
        if !matches!(rt, RT2860 | RT2872 | RT3070 | RT3071 | RT3090 | RT3290 | RT3390 | RT3572 | RT3593 | RT5390 | RT5392 | RT5592) {
            return Err(Fallo::no_soportado(&format!("el chip Ralink {:04x} revisión {:04x}", rt, rev)));
        }
        let ee = Eeprom::leer(&mut *m, rt == RT3290, rt == RT3593)?;
        let (rx, tx, tipo) = ee.antenas();
        let rf = match rt {
            RT3290 | RT5390 | RT5392 => ee.identificador(),
            RT5592 => RF5592,
            _ => tipo,
        };
        if !matches!(
            rf,
            RF2820 | RF2850 | RF2720 | RF2750 | RF3020 | RF2020 | RF3021 | RF3022 | RF3052 | RF3053 | RF3320 | RF3070 | RF3290 | RF5360 | RF5362 | RF5370 | RF5372 | RF5390 | RF5392 | RF5592
        ) {
            return Err(Fallo::no_soportado(&format!("la radio Ralink {:#06x} (chip {:04x})", rf, rt)));
        }
        let rx = if matches!(rt, RT2860 | RT2872) { rx.min(2) } else { rx };
        Ok(Chip { m, rt, rev, rf, ee, rx, tx, filtro: [0; 2], bbp25_26: [0; 2] })
    }

    pub fn es_rf2xxx(&self) -> bool {
        matches!(self.rf, RF2820 | RF2850 | RF2720 | RF2750)
    }

    /// Las radios que además alcanzan 5 GHz.
    pub fn dos_bandas(&self) -> bool {
        matches!(self.rf, RF2850 | RF2750 | RF3052 | RF3053 | RF5592)
    }

    fn despertar_wlan_3290(&mut self) -> Result<(), Fallo> {
        let m = &mut *self.m;
        let v = m.leer(r::WLAN_FUN_CTRL);
        m.escribir(r::WLAN_FUN_CTRL, v & !r::WLAN_CLK_EN | 0xff00_0000 | r::FRC_WL_ANT_SET | r::WLAN_EN);
        espera::pausa_us(100);
        for intento in 0..=10 {
            let listo = hubo(m, 10_000, r::CMB_CTRL, r::CMB_CTRL_PLL_LD | r::CMB_CTRL_XTAL_RDY, r::CMB_CTRL_PLL_LD | r::CMB_CTRL_XTAL_RDY);
            if !listo {
                if intento == 10 {
                    return Err(Fallo::plazo("el PLL y el cristal del RT3290"));
                }
                for v in [0x018, 0x418, 0x618] {
                    m.escribir(0x58, v);
                    espera::pausa_us(100);
                }
            }
            let v = m.leer(r::WLAN_FUN_CTRL) & !r::PCIE_APP0_CLK_REQ | r::WLAN_CLK_EN | r::WLAN_RESET;
            m.escribir(r::WLAN_FUN_CTRL, v);
            espera::pausa_us(10);
            m.escribir(r::WLAN_FUN_CTRL, v & !r::WLAN_RESET);
            if listo {
                break;
            }
        }
        m.escribir(r::INT_SOURCE_CSR, 0x7fff_ffff);
        Ok(())
    }

    fn reloj_pcie_forzado(&mut self) {
        if matches!(self.rt, RT3090 | RT3390 | RT3572 | RT3593 | RT3290 | RT5390 | RT5392 | RT5592) && self.m.es_pcie() {
            self.m.poner(r::AUX_CTRL, r::AUX_CTRL_FORCE_PCIE_CLK | r::AUX_CTRL_WAKE_PCIE_EN);
        }
    }

    pub fn cargar_firmware(&mut self, datos: &[u8]) -> Result<(), Fallo> {
        let usb = self.m.es_usb();
        if self.rt == RT3290 {
            self.despertar_wlan_3290()?;
        }
        self.m.escribir(r::AUTOWAKEUP_CFG, 0);
        esperar_registros(&mut *self.m, if self.rt == RT3290 { r::MAC_CSR0_3290 } else { r::MAC_CSR0 })?;
        if !usb {
            self.reloj_pcie_forzado();
            self.m.escribir(r::PWR_PIN_CFG, 2);
        }
        parar_dma(&mut *self.m);
        let parte: &[u8] = if usb && self.m.firmware_propio()? { &[] } else { parte_del_firmware(datos, self.rt, usb)? };
        self.m.subir(parte)?;
        esperar(&mut *self.m, "que arranque el firmware", 1_000_000, r::PBF_SYS_CTRL, r::PBF_SYS_CTRL_READY, r::PBF_SYS_CTRL_READY)?;
        parar_dma(&mut *self.m);
        self.senal_de_arranque()
    }

    fn senal_de_arranque(&mut self) -> Result<(), Fallo> {
        self.m.escribir(r::H2M_BBP_AGENT, 0);
        self.m.escribir(r::H2M_MAILBOX_CSR, 0);
        if self.m.es_usb() {
            self.m.escribir(r::H2M_INT_SRC, 0);
        }
        mcu(&mut *self.m, r::MCU_BOOT_SIGNAL, 0, 0, 0)?;
        espera::pausa_ms(1);
        Ok(())
    }

    fn iniciar_registros(&mut self, mac: &[u8; 6]) -> Result<(), Fallo> {
        let usb = self.m.es_usb();
        let pcie = self.m.es_pcie();
        let (rt, rev) = (self.rt, self.rev);
        parar_dma(&mut *self.m);

        // Lo propio del bus.
        if usb {
            esperar_registros(&mut *self.m, r::MAC_CSR0)?;
            self.m.quitar(r::PBF_SYS_CTRL, 0x2000);
            self.m.escribir(r::MAC_SYS_CTRL, r::MAC_SYS_RESET_CSR | r::MAC_SYS_RESET_BBP);
            self.m.reiniciar_bus()?;
            self.m.escribir(r::MAC_SYS_CTRL, 0);
        } else {
            self.m.escribir(r::WPDMA_RST_IDX, 0x0001_003f);
            self.m.escribir(r::PBF_SYS_CTRL, 0xe1f);
            self.m.escribir(r::PBF_SYS_CTRL, 0xe00);
            self.reloj_pcie_forzado();
            self.m.escribir(r::PWR_PIN_CFG, 3);
            self.m.escribir(r::MAC_SYS_CTRL, r::MAC_SYS_RESET_CSR | r::MAC_SYS_RESET_BBP);
            self.m.escribir(r::MAC_SYS_CTRL, 0);
        }

        let dac = self.ee.dac_de_prueba();
        let conf1_3290 = rt == RT3290;
        let m = &mut *self.m;
        m.escribir(r::LEGACY_BASIC_RATE, 0x13f);
        m.escribir(r::HT_BASIC_RATE, 0x8003);
        m.escribir(r::MAC_SYS_CTRL, 0);
        m.cambiar(r::BCN_TIME_CFG, 0x001f_ffff, 1600);
        m.escribir(r::RX_FILTER_CFG, r::FILTRO_NORMAL);
        m.cambiar(r::BKOFF_SLOT_CFG, 0xffff, 9 | 2 << 8);

        if conf1_3290 {
            let v = m.leer(r::WLAN_FUN_CTRL);
            if v & r::WLAN_EN != 0 {
                m.escribir(r::WLAN_FUN_CTRL, v | r::PCIE_APP0_CLK_REQ);
            }
            let v = m.leer(r::CMB_CTRL);
            if v & r::CMB_CTRL_LDO0_EN == 0 {
                m.escribir(r::CMB_CTRL, v | r::CMB_CTRL_LDO0_EN | r::CMB_CTRL_LDO_BGSEL);
            }
            m.cambiar(r::OSC_CTRL, 0x1fff, 1 << 31 | 1 << 30 | 0x27);
            m.cambiar(r::COEX_CFG0, 0xff00_0000, 0x5e00_0000);
            m.escribir(r::COEX_CFG2, 0x17 << 16 | 0x93 << 8 | 0x7f);
            m.cambiar(r::PLL_CTRL, 0x0007_0000, 1 << 16);
        }

        // La conmutación de envío de cada chip.
        let segun_dac = |antes: u16| if rev >= antes { 0 } else if dac { 0x2c } else { 0x0f };
        let (cfg0, cfg1, cfg2) = match rt {
            RT3290 => (0x404, Some(0), Some(segun_dac(0x0211))),
            RT3071 | RT3090 | RT3390 => (0x400, Some(0), Some(segun_dac(0x0211))),
            RT3070 if rev < 0x0201 => (0x400, Some(0), Some(0x2c)),
            RT3070 => (0x400, Some(0x80606), Some(0)),
            RT3572 => (0x400, Some(0x80606), None),
            RT3593 => (0x402, Some(0), Some(if rev >= 0x0211 { 0 } else if dac { 0x1f } else { 0x0f })),
            RT5390 | RT5392 => (0x404, Some(0x80606), Some(0)),
            RT5592 => (0x404, Some(0), Some(0)),
            _ => (0, Some(0x80606), None),
        };
        m.escribir(r::TX_SW_CFG0, cfg0);
        if let Some(v) = cfg1 {
            m.escribir(r::TX_SW_CFG1, v);
        }
        if let Some(v) = cfg2 {
            m.escribir(r::TX_SW_CFG2, v);
        }

        m.cambiar(r::TX_LINK_CFG, 0xffff_ffff, 32 | 1 << 12);
        m.cambiar(r::TX_TIMEOUT_CFG, 0x00ff_fff0, 9 << 4 | 32 << 8 | 10 << 16);
        let psdu: u32 = if usb {
            3
        } else if (rt == RT2872 && rev >= 0x0200) || (rt == RT3070 && rev < 0x0200) {
            2
        } else {
            1
        };
        m.cambiar(r::MAX_LEN_CFG, 0x000f_ffff, 3840 | psdu << 12 | 2 << 14 | 10 << 16);
        m.cambiar(r::LED_CFG, 0x7f3f_ffff, 70 | 30 << 8 | 3 << 16 | 3 << 24 | 3 << 26 | 3 << 28 | 1 << 30);
        m.escribir(r::PBF_MAX_PCNT, 0x1f3f_bf9f);
        m.cambiar(r::TX_RTY_CFG, 0x7fff_ffff, 2 | 2 << 8 | 2000 << 16 | 1 << 30);
        m.escribir(r::AUTO_RSP_CFG, 1 | 1 << 1 | 1 << 2);

        // Protección: CCK, OFDM y HT de 20 y 40 MHz.
        let p = |tasa: u32, ctrl: u32, permite: u32| tasa | ctrl << 16 | 1 << 18 | permite << 20;
        const CCK: u32 = 1;
        const OFDM: u32 = 2;
        const MM20: u32 = 4;
        const MM40: u32 = 8;
        const GF20: u32 = 16;
        const GF40: u32 = 32;
        m.escribir(r::CCK_PROT_CFG, p(3, 0, CCK | OFDM | MM20 | GF20));
        m.escribir(r::OFDM_PROT_CFG, p(3, 0, CCK | OFDM | MM20 | GF20));
        m.escribir(r::MM20_PROT_CFG, p(0x4004, 1, OFDM | MM20 | GF20));
        m.escribir(r::MM40_PROT_CFG, p(0x4084, 1, OFDM | MM20 | MM40 | GF20 | GF40));
        m.escribir(r::GF20_PROT_CFG, p(0x4004, 1, OFDM | MM20 | GF20));
        m.escribir(r::GF40_PROT_CFG, p(0x4084, 1, OFDM | MM20 | MM40 | GF20 | GF40));

        if usb {
            m.escribir(r::PBF_CFG, 0x00f4_0006);
            m.escribir(r::WPDMA_GLO_CFG, 3 << 4);
        }
        m.escribir(r::TXOP_CTRL_CFG, 0x3f | 88 << 8);
        m.escribir(r::TXOP_HLDR_ET, if rt == RT5592 { 0x82 } else { 0x02 });
        m.cambiar(r::TX_RTS_CFG, 0x01ff_ffff, 7 | 2353 << 8 | 1 << 24);
        m.escribir(r::EXP_ACK_TIME, 0x0024_00ca);
        // SIFS CCK y OFDM de 16 µs, XIFS 4, EIFS 314, fin por el BB.
        m.escribir(r::XIFS_TIME_CFG, 16 | 16 << 8 | 4 << 16 | 314 << 20 | 1 << 29);
        m.escribir(r::PWR_PIN_CFG, 3);

        // Tablas vacías: claves, estaciones y balizas.
        escribir_bytes(m, 0x7000, &[0; 16]);
        for i in 0..256u32 {
            escribir_bytes(m, 0x1800 + i * 8, &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0, 0]);
            m.escribir(0x6800 + i * 4, 0);
            escribir_bytes(m, 0x6000 + i * 8, &[0; 8]);
        }
        for base in r::HW_BEACON_BASE {
            escribir_bytes(m, base, &[0; 16]);
        }
        if usb {
            m.cambiar(r::US_CYC_CNT, 0xff, 30);
        } else if pcie {
            m.cambiar(r::US_CYC_CNT, 0xff, 125);
        }
        // Las tasas a las que se baja cuando un envío no se confirma.
        m.escribir(r::HT_FBK_CFG0, 0x6543_2100);
        m.escribir(r::HT_FBK_CFG1, 0xedcb_a988);
        m.escribir(r::LG_FBK_CFG0, 0xedcb_a988);
        m.cambiar(r::LG_FBK_CFG1, 0xffff, 0x2100);
        m.quitar(r::AMPDU_BA_WINSIZE, 0x3f);
        // Leer los contadores los pone a cero.
        for i in 0..3 {
            m.leer(r::RX_STA_CNT0 + i * 4);
            m.leer(r::TX_STA_CNT0 + i * 4);
        }
        m.cambiar(r::INT_TIMER_CFG, 0xffff, 6 << 4);
        m.poner(r::CH_TIME_CFG, 0x1f);

        // La dirección propia, con la máscara de «para mí» completa.
        escribir_bytes(m, r::MAC_ADDR_DW0, &[mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], 0xff, 0]);
        Ok(())
    }

    fn despertar_bbp(&mut self) -> Result<(), Fallo> {
        let m = &mut *self.m;
        esperar(m, "que el BBP y la radio queden libres", 100_000, r::MAC_STATUS_CFG, r::MAC_STATUS_BBP_RF_BUSY, 0)?;
        self.senal_de_arranque()?;
        let m = &mut *self.m;
        m.escribir(r::H2M_BBP_AGENT, 0);
        m.escribir(r::H2M_MAILBOX_CSR, 0);
        espera::pausa_ms(1);
        if !espera::hasta(100_000, || !matches!(bbp_leer(m, 0), 0 | 0xff)) {
            return Err(Fallo::plazo("que conteste el procesador de banda base"));
        }
        Ok(())
    }

    /// Los DAC y ADC que sobran con una sola cadena.
    fn apagar_dac_adc(&mut self) {
        let (tx, rx) = (self.tx, self.rx);
        let mut v = bbp_leer(&mut *self.m, 138);
        if tx == 1 {
            v |= 0x20;
        }
        if rx == 1 {
            v &= !0x02;
        }
        bbp_escribir(&mut *self.m, 138, v);
    }

    fn iniciar_bbp(&mut self) {
        let (rt, rev) = (self.rt, self.rev);
        let rx = self.rx;
        let auxiliar = self.ee.diversidad() == 3;
        let bluetooth = self.ee.convive_con_bluetooth();
        let m = &mut *self.m;
        match rt {
            RT2860 | RT2872 => {
                bbp_tabla(m, t::BBP_28XX);
                if rt == RT2860 && rev == 0x0100 {
                    bbp_tabla(m, &[(69, 0x16), (73, 0x12)]);
                }
                if rt == RT2860 && rev == 0x0101 {
                    bbp_escribir(m, 84, 0x19);
                }
            }
            RT3070 | RT3071 | RT3090 => {
                bbp_tabla(m, t::BBP_30XX);
                let nuevo = (rt == RT3070 && rev >= 0x0201) || (rt != RT3070 && rev >= 0x0211);
                bbp_escribir(m, 103, if nuevo { 0xc0 } else { 0 });
                if rt != RT3070 {
                    self.apagar_dac_adc();
                }
            }
            RT3390 => {
                bbp_tabla(m, t::BBP_30XX);
                bbp_escribir(m, 103, if rev >= 0x0211 { 0xc0 } else { 0 });
                self.apagar_dac_adc();
            }
            RT3572 => {
                bbp_escribir(m, 31, 0x08);
                bbp_tabla(m, t::BBP_30XX);
                bbp_escribir(m, 103, 0xc0);
                self.apagar_dac_adc();
            }
            RT3593 => {
                bbp_tabla(m, t::BBP_TEMPRANO);
                bbp_tabla(m, &[(79, 0x13), (80, 0x05), (81, 0x33), (137, 0x0f), (84, 0x19)]);
                if rev >= 0x0211 {
                    bbp_escribir(m, 103, 0xc0);
                }
                // Tampoco toma los ajustes de BBP de la EEPROM.
                return;
            }
            RT3290 => {
                bbp_cambiar(m, 4, 0, 0x40);
                bbp_tabla(m, t::BBP_3290);
                bbp_cambiar(m, 47, 0, 0x80);
                // ADC de 5 bits al adquirir y de 8 para los datos.
                bbp_cambiar(m, 3, 0, 0xc0);
            }
            RT5390 | RT5392 => {
                bbp_cambiar(m, 4, 0, 0x40);
                bbp_tabla(m, t::BBP_53XX);
                if rt == RT5390 {
                    bbp_escribir(m, 106, 0x03);
                } else {
                    bbp_tabla(m, t::BBP_5392);
                }
                self.apagar_dac_adc();
                let m = &mut *self.m;
                if bluetooth {
                    // GPIO 3 y 6 eligen la antena compartida con Bluetooth.
                    let v = m.leer(r::GPIO_CTRL) & !(0x08 | 0x40 | 0x0800 | 0x4000);
                    m.escribir(r::GPIO_CTRL, v | if auxiliar { 0x40 } else { 0x08 });
                }
                // Diversidad de antena por hardware.
                if rt == RT5390 && rev >= 0x0503 {
                    bbp_tabla(m, &[(150, 0), (151, 0), (154, 0)]);
                }
                bbp_cambiar(m, 152, 0x80, if auxiliar { 0 } else { 0x80 });
                bbp_tabla(m, &[(142, 1), (143, 57)]);
            }
            _ => {
                bbp_tabla(m, t::BBP_5592_PRIMERO);
                bbp_cambiar(m, 105, 0x04, if rx == 2 { 0x04 } else { 0 });
                bbp_cambiar(m, 4, 0, 0x40);
                bbp_tabla(m, t::BBP_5592);
                for (i, &v) in t::GLRT_5592.iter().enumerate() {
                    glrt(m, 128 + i as u8, v);
                }
                bbp_cambiar(m, 4, 0, 0x40);
                bbp_cambiar(m, 152, 0x80, if auxiliar { 0 } else { 0x80 });
                if rev >= 0x0221 {
                    bbp_cambiar(m, 254, 0, 0x80);
                }
                bbp_tabla(m, &[(142, 1), (143, 57), (84, 0x19)]);
                if rev >= 0x0221 {
                    bbp_escribir(m, 103, 0xc0);
                }
                // El 5592 no toma los ajustes de BBP de la EEPROM.
                return;
            }
        }
        let m = &mut *self.m;
        for i in 0..16 {
            let v = self.ee.palabra(eeprom::BBP_DE_FABRICA + i);
            if v != 0 && v != 0xffff {
                bbp_escribir(m, (v >> 8) as u8, v as u8);
            }
        }
    }

    /// Calibra el filtro de recepción con el tono de prueba del BBP.
    fn calibrar_filtro(&mut self, ancho40: bool, meta: u8) -> u8 {
        let m = &mut *self.m;
        let mut calib: u8 = if ancho40 { 0x27 } else { 0x07 };
        rf_escribir(m, 24, calib);
        bbp_cambiar(m, 4, 0x18, if ancho40 { 0x10 } else { 0 });
        rf_cambiar(m, 31, 0x20, if ancho40 { 0x20 } else { 0 });
        // Lazo de banda base.
        rf_cambiar(m, 22, 0, 0x01);
        bbp_escribir(m, 24, 0);
        let mut paso = 0;
        for _ in 0..100 {
            bbp_escribir(m, 25, 0x90);
            espera::pausa_ms(1);
            paso = bbp_leer(m, 55);
            if paso != 0 {
                break;
            }
        }
        bbp_escribir(m, 24, 0x06);
        let mut de_mas = false;
        for _ in 0..100 {
            bbp_escribir(m, 25, 0x90);
            espera::pausa_ms(1);
            let corte = bbp_leer(m, 55);
            let caida = i16::from(paso) - i16::from(corte);
            if caida > i16::from(meta) {
                break;
            }
            calib = calib.wrapping_add(1);
            de_mas |= caida == i16::from(meta);
            rf_escribir(m, 24, calib);
        }
        let calib = calib.wrapping_sub(u8::from(de_mas));
        rf_escribir(m, 24, calib);
        calib
    }

    fn calibrar_filtros(&mut self) {
        let (meta20, meta40) = if self.rt == RT3070 { (0x16, 0x19) } else { (0x13, 0x15) };
        self.filtro = [self.calibrar_filtro(false, meta20), self.calibrar_filtro(true, meta40)];
        let m = &mut *self.m;
        self.bbp25_26 = [bbp_leer(m, 25), bbp_leer(m, 26)];
        bbp_escribir(m, 24, 0);
        rf_cambiar(m, 22, 0x01, 0);
        bbp_cambiar(m, 4, 0x18, 0);
    }

    /// Reinicia la calibración de la radio con el bit 7 de `registro`.
    fn calibrar_radio(&mut self, registro: u8) {
        let m = &mut *self.m;
        let v = rf_leer(m, registro) | 0x80;
        rf_escribir(m, registro, v);
        espera::pausa_ms(1);
        rf_escribir(m, registro, v & !0x80);
    }

    /// Lo último de la radio de los RT3xxx.
    fn modo_normal_3xxx(&mut self) {
        let (rt, rev, rx, tx) = (self.rt, self.rev, self.rx, self.tx);
        let lna_2g = self.ee.lna_externo_2g();
        let mezclador = self.ee.mezclador(false);
        let m = &mut *self.m;
        let mut v = rf_leer(m, 17) & !0x08;
        let viejo = rt == RT3070 || (matches!(rt, RT3071 | RT3090 | RT3390) && rev < 0x0211);
        if viejo && !lna_2g {
            v |= 0x20;
        }
        if mezclador >= if rt == RT3070 { 1 } else { 2 } {
            v = v & !0x07 | mezclador;
        }
        rf_escribir(m, 17, v);
        if rt == RT3090 {
            let mut v = bbp_leer(m, 138);
            if rx == 1 {
                v &= !0x02;
            }
            if tx == 1 {
                v |= 0x20;
            }
            bbp_escribir(m, 138, v);
        }
        if rt == RT3070 {
            rf_cambiar(m, 27, 0x77, if rev < 0x0201 { 3 } else { 0 });
        } else if matches!(rt, RT3071 | RT3090 | RT3390) {
            rf_cambiar(m, 1, 0x04 | 0x08, 0x01 | 0x10 | 0x20);
            rf_cambiar(m, 15, 0x08, 0);
            rf_cambiar(m, 20, 0x08, 0);
            rf_cambiar(m, 21, 0x08, 0);
        }
    }

    /// El arranque de la radio de tres cadenas (RF3053).
    fn iniciar_radio_3593(&mut self) {
        let rx = self.rx;
        let m = &mut *self.m;
        // GPIO 4 y 7 pasan a gobernar los amplificadores de recepción.
        m.quitar(r::GPIO_SWITCH, 0x10 | 0x80);
        rf_tabla(m, t::RF_3593);
        rf_cambiar(m, 2, 0, 0x80);
        self.ajustar_frecuencia();
        let m = &mut *self.m;
        rf_cambiar(m, 18, 0, 0x40);
        m.cambiar(r::LDO_CFG0, 0x1f00_0000, 1 << 24 | 3 << 26);
        espera::pausa_ms(1);
        m.cambiar(r::LDO_CFG0, 0x1c00_0000, 0);
        // El filtro de recepción no se mide: valores fijos para 20 y 40 MHz.
        self.filtro = [0x1f, 0x2f];
        let m = &mut *self.m;
        self.bbp25_26 = [bbp_leer(m, 25), bbp_leer(m, 26)];
        m.poner(r::OPT_14_CSR, 1);
        // Modo normal.
        rf_cambiar(m, 50, 0x10, 0);
        rf_cambiar(m, 51, 0x1c, 0);
        rf_cambiar(m, 38, 0x20, 0);
        rf_cambiar(m, 39, 0x80, 0);
        rf_cambiar(m, 1, 0, 0x03);
        rf_cambiar(m, 30, 0x18, 0x10);
        // Lo del BBP que va después de la radio.
        bbp_cambiar(m, 105, 0x04, if rx == 1 { 0 } else { 0x04 });
        bbp_cambiar(m, 4, 0, 0x40);
        bbp_tabla(m, t::BBP_3593_DESPUES);
    }

    fn modo_normal_5xxx(&mut self) {
        let (rx, tx) = (self.rx, self.tx);
        let m = &mut *self.m;
        let mut v = bbp_leer(m, 138);
        if rx == 1 {
            v &= !0x02;
        }
        if tx == 1 {
            v |= 0x20;
        }
        bbp_escribir(m, 138, v);
        rf_cambiar(m, 38, 0x20, 0);
        rf_cambiar(m, 39, 0x80, 0);
        bbp_cambiar(m, 4, 0, 0x40);
        // Modo común de recepción: 2.
        rf_cambiar(m, 30, 0x18, 0x10);
    }

    fn iniciar_radio(&mut self) {
        let (rt, rev) = (self.rt, self.rev);
        let usb = self.m.es_usb();
        match rt {
            // Las radios RF2xxx no tienen arranque propio.
            RT2860 | RT2872 => return,
            RT3070 | RT3071 | RT3090 => {
                self.calibrar_radio(30);
                let dac = self.ee.dac_de_prueba();
                let m = &mut *self.m;
                rf_tabla(m, t::RF_30XX);
                // LDO_CFG0: BGSEL en 25:24 y el voltaje del núcleo en 28:26.
                if rt == RT3070 && rev < 0x0201 {
                    m.cambiar(r::LDO_CFG0, 0x1f00_0000, 1 << 24 | 3 << 26);
                } else if rt != RT3070 {
                    rf_escribir(m, 31, 0x14);
                    rf_cambiar(m, 6, 0, 0x40);
                    let mut v = m.leer(r::LDO_CFG0) & !0x0300_0000 | 1 << 24;
                    if rev < 0x0211 {
                        v = v & !0x1c00_0000 | if dac { 3 << 26 } else { 0 };
                    }
                    m.escribir(r::LDO_CFG0, v);
                    m.quitar(r::GPIO_SWITCH, 0x20);
                }
                self.calibrar_filtros();
                if (rt == RT3070 && rev < 0x0201) || (rt != RT3070 && rev < 0x0211) {
                    rf_escribir(&mut *self.m, 27, 0x03);
                }
                self.m.poner(r::OPT_14_CSR, 1);
                self.modo_normal_3xxx();
            }
            RT3593 => self.iniciar_radio_3593(),
            RT3290 => {
                self.calibrar_radio(2);
                let m = &mut *self.m;
                rf_tabla(m, t::RF_3290);
                rf_cambiar(m, 29, 0xc0, 0xc0);
                m.poner(r::OPT_14_CSR, 1);
                self.modo_normal_3xxx();
            }
            RT3390 => {
                self.calibrar_radio(30);
                let m = &mut *self.m;
                rf_tabla(m, t::RF_3390);
                m.quitar(r::GPIO_SWITCH, 0x20);
                self.calibrar_filtros();
                if rev < 0x0211 {
                    rf_escribir(&mut *self.m, 27, 0x03);
                }
                self.m.poner(r::OPT_14_CSR, 1);
                self.modo_normal_3xxx();
            }
            RT3572 => {
                self.calibrar_radio(30);
                let m = &mut *self.m;
                rf_tabla(m, t::RF_3572);
                rf_cambiar(m, 6, 0, 0x40);
                m.cambiar(r::LDO_CFG0, 0x1f00_0000, 1 << 24 | 3 << 26);
                espera::pausa_ms(1);
                m.cambiar(r::LDO_CFG0, 0x1f00_0000, 1 << 24);
                self.calibrar_filtros();
                self.m.poner(r::OPT_14_CSR, 1);
                self.modo_normal_3xxx();
            }
            RT5390 => {
                self.calibrar_radio(2);
                let f = rev >= 0x0502;
                let m = &mut *self.m;
                rf_tabla(m, t::RF_5390);
                let r25 = if usb && f { 0x80 } else { 0xc0 };
                let r61 = match (f, usb) {
                    (true, true) => 0xd1,
                    (true, false) => 0xd5,
                    (false, true) => 0xdd,
                    (false, false) => 0xb5,
                };
                rf_tabla(m, &[(6, if f { 0xe0 } else { 0xa0 }), (25, r25), (46, if f { 0x73 } else { 0x7b }), (53, if f { 0x00 } else { 0x84 }), (56, if f { 0x42 } else { 0x22 }), (61, r61)]);
                self.modo_normal_5xxx();
                self.m.poner(r::OPT_14_CSR, 1);
            }
            RT5392 => {
                self.calibrar_radio(2);
                rf_tabla(&mut *self.m, t::RF_5392);
                self.modo_normal_5xxx();
                self.m.poner(r::OPT_14_CSR, 1);
            }
            _ => {
                self.calibrar_radio(30);
                let m = &mut *self.m;
                rf_tabla(m, t::RF_5592);
                rf_escribir(m, 2, 0x80);
                espera::pausa_ms(1);
                self.ajustar_frecuencia();
                if rev >= 0x0221 {
                    bbp_escribir(&mut *self.m, 103, 0xc0);
                }
                self.modo_normal_5xxx();
                if rev < 0x0221 {
                    rf_escribir(&mut *self.m, 27, 0x03);
                }
                self.m.poner(r::OPT_14_CSR, 1);
            }
        }
    }

    /// Lleva el cristal al ajuste de fábrica (RF3070, 3290, 53xx y 5592), de a
    /// un paso para no soltar el enganche.
    pub fn ajustar_frecuencia(&mut self) {
        let fabrica = self.ee.frecuencia();
        let meta = (fabrica & 0x7f).min(0x5f);
        let antes = rf_leer(&mut *self.m, 17);
        let mut actual = antes & 0x7f;
        if actual == meta {
            return;
        }
        if self.m.es_usb() {
            // Por USB el MCU hace la rampa solo.
            let _ = mcu(&mut *self.m, r::MCU_FREQ_OFFSET, 0xff, meta, antes);
            return;
        }
        while actual != meta {
            actual = if actual < meta { actual + 1 } else { actual - 1 };
            rf_escribir(&mut *self.m, 17, antes & !0x7f | actual);
            espera::pausa_us(1000);
        }
    }

    /// Despierta la radio, inicia MAC, BBP y RF y arranca el movimiento de datos.
    pub fn encender(&mut self, mac: &[u8; 6], txwi: usize, rxwi: usize) -> Result<(), Fallo> {
        if self.m.es_usb() {
            mcu(&mut *self.m, r::MCU_WAKEUP, 0xff, 0, 2)?;
        }
        esperar_dma(&mut *self.m)?;
        self.iniciar_registros(mac)?;
        self.despertar_bbp()?;
        self.iniciar_bbp();
        self.iniciar_radio();
        if self.m.es_usb() && matches!(self.rt, RT3070 | RT3071 | RT3572) {
            espera::pausa_us(200);
            mcu(&mut *self.m, r::MCU_CURRENT, 0, 0, 0)?;
            espera::pausa_us(10);
        }
        self.m.escribir(r::MAC_SYS_CTRL, r::MAC_SYS_ENABLE_TX);
        espera::pausa_us(50);
        self.m.abrir_datos(txwi, rxwi)?;
        self.m.poner(r::WPDMA_GLO_CFG, r::WPDMA_TX_EN | r::WPDMA_RX_EN | r::WPDMA_TX_WRITEBACK_DONE);
        self.m.escribir(r::MAC_SYS_CTRL, r::MAC_SYS_ENABLE_TX | r::MAC_SYS_ENABLE_RX);
        // La configuración de fábrica de los LED, que maneja el MCU.
        let (ag, act, polaridad) = self.ee.leds();
        for (orden, v) in [(r::MCU_LED_AG_CONF, ag), (r::MCU_LED_ACT_CONF, act), (r::MCU_LED_POLARITY, polaridad)] {
            mcu(&mut *self.m, orden, 0xff, v as u8, (v >> 8) as u8)?;
        }
        if !self.m.es_usb() {
            self.dormir_mcu(false)?;
        }
        Ok(())
    }

    fn dormir_mcu(&mut self, dormir: bool) -> Result<(), Fallo> {
        if dormir {
            return mcu(&mut *self.m, r::MCU_SLEEP, r::TOKEN_SLEEP, 0xff, 0x01);
        }
        // Un ciclo dormir-despertar deja el MCU al tanto de la radio.
        self.m.escribir(r::H2M_MAILBOX_STATUS, u32::MAX);
        self.m.escribir(r::H2M_MAILBOX_CID, u32::MAX);
        mcu(&mut *self.m, r::MCU_SLEEP, r::TOKEN_RADIO_OFF, 0xff, 0x02)?;
        espera::pausa_ms(1);
        mcu(&mut *self.m, r::MCU_WAKEUP, r::TOKEN_WAKEUP, 0, 0)?;
        espera::pausa_ms(1);
        Ok(())
    }

    /// Duerme el chip hasta la baliza que hace `balizas`: el autodespertar lo
    /// levanta a tiempo donde el MCU lo maneja solo.
    pub fn dormir(&mut self, balizas: u8) -> Result<(), Fallo> {
        self.m.escribir(r::AUTOWAKEUP_CFG, 0);
        let saltadas = u32::from(balizas.clamp(1, 128) - 1);
        self.m.escribir(r::AUTOWAKEUP_CFG, 5 | saltadas << 8 | 1 << 15);
        if self.m.es_usb() {
            return mcu(&mut *self.m, r::MCU_SLEEP, 0xff, 0xff, 2);
        }
        self.m.escribir(r::H2M_MAILBOX_STATUS, u32::MAX);
        self.m.escribir(r::H2M_MAILBOX_CID, u32::MAX);
        self.dormir_mcu(true)
    }

    pub fn despertar(&mut self) -> Result<(), Fallo> {
        self.m.quitar(r::AUTOWAKEUP_CFG, 0xffff);
        if self.m.es_usb() {
            mcu(&mut *self.m, r::MCU_WAKEUP, 0xff, 0, 2)?;
        } else {
            mcu(&mut *self.m, r::MCU_WAKEUP, r::TOKEN_WAKEUP, 0, 2)?;
            // La respuesta llega en cualquiera de los cuatro huecos del buzón.
            let m = &mut *self.m;
            let contesto = espera::hasta(200_000, || m.leer(r::H2M_MAILBOX_CID).to_le_bytes().contains(&r::TOKEN_WAKEUP));
            m.escribir(r::H2M_MAILBOX_STATUS, u32::MAX);
            m.escribir(r::H2M_MAILBOX_CID, u32::MAX);
            if !contesto {
                return Err(Fallo::plazo("que el MCU despierte"));
            }
        }
        espera::pausa_ms(1);
        Ok(())
    }

    /// Calla la radio y el DMA y duerme el MCU.
    pub fn apagar(&mut self) {
        parar_dma(&mut *self.m);
        let _ = esperar_dma(&mut *self.m);
        self.m.quitar(r::MAC_SYS_CTRL, r::MAC_SYS_ENABLE_TX | r::MAC_SYS_ENABLE_RX);
        self.m.detener_datos();
        let _ = if self.m.es_usb() {
            mcu(&mut *self.m, r::MCU_SLEEP, 0xff, 0xff, 2)
        } else {
            self.dormir_mcu(true)
        };
    }
}
