//! La banda base y la radio. Los registros de la radio (RF6052) se alcanzan por
//! un bus serie a través de la banda base. Aquí se cargan sus tablas y se
//! sintoniza el canal y el ancho.

use controlador::espera::{pausa_ms, pausa_us};
use controlador::fallo::Fallo;

use crate::bus::{Bus, TipoBus, m8, m16, m32};
use crate::chip::{Chip, Variante};
use crate::regs as r;
use crate::tablas::{self, Placa};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Camino {
    A,
    B,
}

/// Los registros de la banda base que dan acceso a cada camino.
struct Acceso {
    hssi1: u16,
    hssi2: u16,
    lssi_escribe: u16,
    lssi_lee: u16,
    hspi_lee: u16,
    control: u16,
    salidas: u16,
}

fn acceso(c: Camino) -> Acceso {
    match c {
        Camino::A => Acceso {
            hssi1: r::FPGA0_XA_HSSI_PARM1,
            hssi2: r::FPGA0_XA_HSSI_PARM2,
            lssi_escribe: r::FPGA0_XA_LSSI_PARM,
            lssi_lee: r::FPGA0_XA_LSSI_READBACK,
            hspi_lee: r::HSPI_XA_READBACK,
            control: r::FPGA0_XA_RF_SW_CTRL,
            salidas: r::FPGA0_XA_RF_INT_OE,
        },
        Camino::B => Acceso {
            hssi1: r::FPGA0_XB_HSSI_PARM1,
            hssi2: r::FPGA0_XB_HSSI_PARM2,
            lssi_escribe: r::FPGA0_XB_LSSI_PARM,
            lssi_lee: r::FPGA0_XB_LSSI_READBACK,
            hspi_lee: r::HSPI_XB_READBACK,
            control: r::FPGA0_XB_RF_SW_CTRL,
            salidas: r::FPGA0_XB_RF_INT_OE,
        },
    }
}

pub(crate) fn leer(bus: &dyn Bus, c: Camino, reg: u8) -> u32 {
    let a = acceso(c);
    let hssia = bus.leer32(r::FPGA0_XA_HSSI_PARM2);
    let base = if c == Camino::A { hssia } else { bus.leer32(a.hssi2) };
    let pedido = (base & !r::FPGA0_HSSI_PARM2_ADDR_MASK)
        | (u32::from(reg) << r::FPGA0_HSSI_PARM2_ADDR_SHIFT)
        | r::FPGA0_HSSI_PARM2_EDGE_READ;
    bus.escribir32(r::FPGA0_XA_HSSI_PARM2, hssia & !r::FPGA0_HSSI_PARM2_EDGE_READ);
    pausa_us(10);
    bus.escribir32(a.hssi2, pedido);
    pausa_us(100);
    bus.escribir32(r::FPGA0_XA_HSSI_PARM2, hssia | r::FPGA0_HSSI_PARM2_EDGE_READ);
    pausa_us(10);
    let v = if bus.leer32(a.hssi1) & r::FPGA0_HSSI_PARM1_PI != 0 {
        bus.leer32(a.hspi_lee)
    } else {
        bus.leer32(a.lssi_lee)
    };
    v & 0x000f_ffff
}

pub(crate) fn escribir(bus: &dyn Bus, chip: Chip, c: Camino, reg: u8, dato: u32) {
    let palabra = (u32::from(reg) << r::FPGA0_LSSI_PARM_ADDR_SHIFT) | (dato & r::FPGA0_LSSI_PARM_DATA_MASK);
    // El 8192E no deja escribir la radio con su ahorro encendido.
    if chip == Chip::R8192E {
        m32(bus, r::FPGA0_POWER_SAVE, 0x0002_0000, 0);
    }
    bus.escribir32(acceso(c).lssi_escribe, palabra);
    pausa_us(1);
    if chip == Chip::R8192E {
        m32(bus, r::FPGA0_POWER_SAVE, 0, 0x0002_0000);
    }
}

/// Las direcciones que en las tablas significan una pausa.
fn pausa_de_tabla(direccion: u32) -> bool {
    match direccion {
        0xfe => pausa_ms(50),
        0xfd => pausa_ms(5),
        0xfc => pausa_ms(1),
        0xfb => pausa_us(50),
        0xfa => pausa_us(5),
        0xf9 => pausa_us(1),
        _ => return false,
    }
    true
}

/// La tabla del MAC: un byte por registro.
pub(crate) fn cargar_mac(bus: &dyn Bus, tabla: &[u8], placa: &Placa) {
    tablas::recorrer(tabla, placa, |a, v| {
        if let Ok(a) = u16::try_from(a) {
            bus.escribir8(a, v as u8);
        }
    });
}

/// Tablas de banda base y de ganancia automática: 32 bits por registro.
fn cargar_bb(bus: &dyn Bus, tabla: &[u8], placa: &Placa) {
    tablas::recorrer(tabla, placa, |a, v| {
        if pausa_de_tabla(a) {
            return;
        }
        if let Ok(a) = u16::try_from(a) {
            bus.escribir32(a, v);
            pausa_us(1);
        }
    });
}

fn cargar_radio(bus: &dyn Bus, chip: Chip, c: Camino, tabla: &[u8], placa: &Placa) {
    let a = acceso(c);
    let entorno = u32::from(bus.leer16(a.control)) & r::FPGA0_RF_RFENV;
    m32(bus, a.salidas, 0, 1 << 20);
    pausa_us(1);
    m32(bus, a.salidas, 0, 1 << 4);
    pausa_us(1);
    m32(bus, a.hssi2, r::FPGA0_HSSI_3WIRE_ADDR_LEN, 0);
    pausa_us(1);
    m32(bus, a.hssi2, r::FPGA0_HSSI_3WIRE_DATA_LEN, 0);
    pausa_us(1);
    tablas::recorrer(tabla, placa, |d, v| {
        if pausa_de_tabla(d) {
            return;
        }
        if let Ok(d) = u8::try_from(d) {
            escribir(bus, chip, c, d, v);
        }
    });
    m16(bus, a.control, r::FPGA0_RF_RFENV, entorno);
}

/// Enciende y programa la banda base y la ganancia automática.
pub(crate) fn iniciar_bb(bus: &dyn Bus, v: &Variante, placa: &Placa, cristal: Option<u8>) -> Result<(), Fallo> {
    let t = tablas::tablas(v);
    let base = r::SYS_FUNC_BB_GLB_RSTN | r::SYS_FUNC_BBRSTB;
    let radio = (r::RF_ENABLE | r::RF_RSTB | r::RF_SDMRSTB) as u8;
    let pcie = (r::SYS_FUNC_PPLL | r::SYS_FUNC_PCIEA | r::SYS_FUNC_DIO_PCIE | base) as u8;
    let usb = (r::SYS_FUNC_USBA | r::SYS_FUNC_USBD | base) as u8;
    match (v.chip, v.bus) {
        // Los USB y SDIO del 8192C y el 8723A comparten el arranque.
        (Chip::R8192C, TipoBus::Usb | TipoBus::Sdio) | (Chip::R8723A, _) => {
            m8(bus, r::AFE_PLL_CTRL, 0, if v.chip == Chip::R8723A { 1 << 1 } else { r::AFE_PLL_320_ENABLE });
            pausa_us(2);
            bus.escribir8(r::AFE_PLL_CTRL + 1, 0xff);
            pausa_us(2);
            m16(bus, r::SYS_FUNC, 0, base);
            let bt = if v.bluetooth { r::AFE_XTAL_BT_GATE } else { 0 };
            m32(bus, r::AFE_XTAL_CTRL, r::AFE_XTAL_RF_GATE | bt, 0);
            bus.escribir8(r::RF_CTRL, radio);
        }
        (Chip::R8192C, TipoBus::Pci) => {
            m16(bus, r::SYS_FUNC, 0, (1 << 13) | (1 << 0) | (1 << 1));
            bus.escribir8(r::AFE_PLL_CTRL, 0x83);
            bus.escribir8(r::AFE_PLL_CTRL + 1, 0xdb);
            bus.escribir8(r::RF_CTRL, radio);
            bus.escribir8(r::SYS_FUNC, pcie);
            bus.escribir8(r::AFE_XTAL_CTRL + 1, 0x80);
            m32(bus, r::LEDCFG0, 0, 1 << 23);
        }
        (_, TipoBus::Pci) => {
            m16(bus, r::SYS_FUNC, 0, (1 << 13) | (1 << 0) | (1 << 1));
            bus.escribir8(r::RF_CTRL, radio);
            bus.escribir8(r::SYS_FUNC, pcie);
            m32(bus, 0x004c, 0, 1 << 23);
            if v.chip != Chip::R8188E {
                bus.escribir8(r::AFE_XTAL_CTRL + 1, 0x80);
            }
        }
        (Chip::R8723B, TipoBus::Sdio) => {
            m16(bus, r::SYS_FUNC, 0, (1 << 13) | (1 << 0) | (1 << 1));
            // Antena del camino S1.
            bus.escribir32(r::S0S1_PATH_SWITCH, 0x280);
            bus.escribir8(r::RF_CTRL, radio);
            pausa_ms(1);
            escribir(bus, v.chip, Camino::A, r::RF6052_REG_IQADJ_G1 as u8, 0x780);
            bus.escribir8(r::SYS_FUNC, pcie);
            bus.escribir8(r::AFE_XTAL_CTRL + 1, 0x80);
        }
        (Chip::R8188E, _) => {
            m16(bus, r::SYS_FUNC, 0, base | r::SYS_FUNC_DIO_RF);
            bus.escribir8(r::RF_CTRL, radio);
            bus.escribir8(r::SYS_FUNC, usb);
        }
        (Chip::R8188F, _) => {
            m16(bus, r::SYS_FUNC, 0, base | r::SYS_FUNC_DIO_RF);
            bus.escribir8(r::RF_CTRL, radio);
            pausa_us(10);
            escribir(bus, v.chip, Camino::A, r::RF6052_REG_IQADJ_G1 as u8, 0x780);
            bus.escribir8(r::SYS_FUNC, usb);
        }
        (Chip::R8192E, _) => {
            m16(bus, r::SYS_FUNC, 0, base | r::SYS_FUNC_DIO_RF);
            bus.escribir8(r::RF_CTRL, radio);
            m16(bus, r::SYS_FUNC, 0, r::SYS_FUNC_USBA | r::SYS_FUNC_USBD | r::SYS_FUNC_DIO_RF | base);
            bus.escribir8(r::RF_CTRL, radio);
        }
        (Chip::R8723B, TipoBus::Usb) => {
            m16(bus, r::SYS_FUNC, 0, base | r::SYS_FUNC_DIO_RF);
            bus.escribir32(r::S0S1_PATH_SWITCH, 0);
            bus.escribir8(r::RF_CTRL, radio);
            bus.escribir8(r::SYS_FUNC, 0xe3);
            bus.escribir8(r::AFE_XTAL_CTRL + 1, 0x80);
        }
    }
    cargar_bb(bus, t.bb, placa);
    if v.chip == Chip::R8192C && v.alta_potencia && v.umc && v.corte == 1 {
        bus.escribir8(r::OFDM0_AGC_PARM1 + 2, 0x50);
    }
    cargar_bb(bus, t.agc, placa);
    if matches!((v.chip, v.bus), (Chip::R8192C, TipoBus::Usb)) {
        // Los reguladores de 1,5 y 1,2 V.
        let lda15 = r::LDOA15_ENABLE | r::LDOA15_OBUF;
        let ld12 = r::LDOV12D_ENABLE | (1 << 2) | (2 << r::LDOV12D_VADJ_SHIFT);
        bus.escribir32(r::LDOA15_CTRL, (1 << 24) | (0x57 << 16) | (ld12 << 8) | lda15);
    }
    if v.tx == 1 && v.rx == 2 {
        un_envio_dos_recepciones(bus);
    }
    if let Some(c) = cristal {
        poner_cristal(bus, v.chip, c);
    }
    if v.chip == Chip::R8192E && v.bus == TipoBus::Usb {
        bus.escribir32(r::AFE_XTAL_CTRL, 0x000f_81fb);
    }
    match bus.tomar_error() {
        Some(f) => Err(f.en("programar la banda base")),
        None => Ok(()),
    }
}

/// Un solo envío con dos recepciones (8191C): se apunta todo al camino B.
fn un_envio_dos_recepciones(bus: &dyn Bus) {
    m32(bus, r::FPGA0_TX_INFO, 3, 1 << 1);
    m32(bus, r::FPGA1_TX_INFO, 0x0030_0033, 0x0020_0022);
    m32(bus, r::CCK0_AFE_SETTING, 0xff00_0000 | r::CCK0_AFE_RX_MASK, 0x4000_0000 | r::CCK0_AFE_RX_ANT_B);
    m32(
        bus,
        r::OFDM0_TRX_PATH_ENABLE,
        r::OFDM_RF_PATH_RX_MASK | r::OFDM_RF_PATH_TX_MASK,
        r::OFDM_RF_PATH_RX_A | r::OFDM_RF_PATH_RX_B | r::OFDM_RF_PATH_TX_B,
    );
    m32(bus, r::OFDM0_AGC_PARM1, (1 << 4) | (1 << 5), 1 << 4);
    for reg in [r::TX_CCK_RFON, r::TX_CCK_BBON, r::TX_OFDM_RFON, r::TX_OFDM_BBON, r::TX_TO_TX] {
        m32(bus, reg, (1 << 27) | (1 << 26), 1 << 27);
    }
}

/// El ajuste de carga del cristal que midió la fábrica.
fn poner_cristal(bus: &dyn Bus, chip: Chip, c: u8) {
    let c = u32::from(c & 0x3f);
    match chip {
        Chip::R8188E | Chip::R8188F => {
            m32(bus, r::AFE_XTAL_CTRL, 0x007f_f800, (c << 17) | (c << 11));
        }
        Chip::R8723A | Chip::R8723B | Chip::R8192E => {
            m32(bus, r::MAC_PHY_CTRL, 0x00ff_f000, (c << 18) | (c << 12));
        }
        Chip::R8192C => {}
    }
}

/// Carga las tablas de la radio.
pub(crate) fn iniciar_radio(bus: &dyn Bus, v: &Variante, placa: &Placa) -> Result<(), Fallo> {
    let t = tablas::tablas(v);
    cargar_radio(bus, v.chip, Camino::A, t.a, placa);
    if !t.b.is_empty() {
        cargar_radio(bus, v.chip, Camino::B, t.b, placa);
    }
    match (v.chip, v.bus) {
        (Chip::R8723A, TipoBus::Usb) => {
            bus.escribir32(r::AFE_XTAL_CTRL, 0x0381_808d);
            bus.escribir32(r::AFE_PLL_CTRL, 0xf0ff_ff83);
            bus.escribir32(r::AFE_PLL_CTRL, 0xf0ff_ff82);
            bus.escribir32(r::AFE_PLL_CTRL, 0xf0ff_ff83);
        }
        (Chip::R8723B, _) => {
            // Calibración del lazo con el conmutador de antena apartado.
            escribir(bus, v.chip, Camino::A, 0xb0, 0xdfbe0);
            escribir(bus, v.chip, Camino::A, r::RF6052_REG_MODE_AG as u8, 0x8c01);
            pausa_ms(200);
            escribir(bus, v.chip, Camino::A, 0xb0, 0xdffe0);
        }
        _ => {}
    }
    match bus.tomar_error() {
        Some(f) => Err(f.en("programar la radio")),
        None => Ok(()),
    }
}

/// Canal de la banda de 2,4 GHz. Con 40 MHz, `arriba` dice dónde va el canal
/// secundario y la radio se centra entre los dos.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sintonia {
    pub canal: u8,
    /// `Some` si son 40 MHz.
    pub arriba: Option<bool>,
    /// Si el enlace usa HT (cambia los tiempos entre tramas).
    pub ht: bool,
}

impl Sintonia {
    fn centro(&self) -> u8 {
        match self.arriba {
            Some(true) => self.canal.saturating_add(2),
            Some(false) => self.canal.saturating_sub(2),
            None => self.canal,
        }
    }
}

fn caminos(v: &Variante) -> &'static [Camino] {
    if v.radios == 2 { &[Camino::A, Camino::B] } else { &[Camino::A] }
}

/// Cambia un campo del registro de canal y ancho de cada radio.
fn radios(bus: &dyn Bus, v: &Variante, quita: u32, pone: u32) {
    for &c in caminos(v) {
        let reg = r::RF6052_REG_MODE_AG as u8;
        let actual = leer(bus, c, reg);
        escribir(bus, v.chip, c, reg, (actual & !quita) | pone);
    }
}

/// Los dos bloques de la banda base pasan juntos a 20 o 40 MHz.
fn ancho_bb(bus: &dyn Bus, s: &Sintonia) {
    let modo = if s.arriba.is_some() { r::FPGA_RF_MODE } else { 0 };
    m32(bus, r::FPGA0_RF_MODE, r::FPGA_RF_MODE, modo);
    m32(bus, r::FPGA1_RF_MODE, r::FPGA_RF_MODE, modo);
}

/// La posición del canal primario dentro de los 40 MHz.
fn primario(bus: &dyn Bus, arriba: bool) {
    m32(bus, r::CCK0_SYSTEM, r::CCK0_SIDEBAND, if arriba { 0 } else { r::CCK0_SIDEBAND });
    let lstf = if arriba { r::OFDM_LSTF_PRIME_CH_LOW } else { r::OFDM_LSTF_PRIME_CH_HIGH };
    m32(bus, r::OFDM1_LSTF, r::OFDM_LSTF_PRIME_CH_MASK, lstf);
    let ps = if arriba { r::FPGA0_PS_UPPER_CHANNEL } else { r::FPGA0_PS_LOWER_CHANNEL };
    m32(bus, r::FPGA0_POWER_SAVE, r::FPGA0_PS_LOWER_CHANNEL | r::FPGA0_PS_UPPER_CHANNEL, ps);
}

/// Los tiempos cortos entre tramas, que dependen de si hay HT.
fn tiempos(bus: &dyn Bus, ht: bool) {
    let v = if ht { 0x0e } else { 0x0a };
    bus.escribir8(r::SIFS_CCK + 1, v);
    bus.escribir8(r::SIFS_OFDM + 1, v);
    bus.escribir16(r::R2T_SIFS, 0x0808);
    bus.escribir16(r::T2T_SIFS, 0x0a0a);
}

pub(crate) fn sintonizar(bus: &dyn Bus, v: &Variante, s: &Sintonia) -> Result<(), Fallo> {
    match v.chip {
        Chip::R8192C | Chip::R8723A => sintonizar_gen1(bus, v, s),
        Chip::R8188E => sintonizar_8188e(bus, v, s),
        Chip::R8188F => sintonizar_8188f(bus, v, s),
        Chip::R8192E | Chip::R8723B => sintonizar_gen2(bus, v, s),
    }
    match bus.tomar_error() {
        Some(f) => Err(f.en("cambiar de canal")),
        None => Ok(()),
    }
}

fn sintonizar_gen1(bus: &dyn Bus, v: &Variante, s: &Sintonia) {
    match s.arriba {
        None => {
            m8(bus, r::BW_OPMODE, 0, r::BW_OPMODE_20MHZ);
            ancho_bb(bus, s);
            m32(bus, r::FPGA0_ANALOG2, 0, r::FPGA0_ANALOG2_20MHZ);
        }
        Some(arriba) => {
            m8(bus, r::BW_OPMODE, r::BW_OPMODE_20MHZ, 0);
            let sub = if arriba { r::RSR_RSC_LOWER_SUB_CHANNEL } else { r::RSR_RSC_UPPER_SUB_CHANNEL };
            m32(bus, r::RESPONSE_RATE_SET, r::RSR_RSC_BANDWIDTH_40M, sub);
            ancho_bb(bus, s);
            primario(bus, arriba);
            m32(bus, r::FPGA0_ANALOG2, r::FPGA0_ANALOG2_20MHZ, 0);
        }
    }
    radios(bus, v, r::MODE_AG_CHANNEL_MASK, u32::from(s.centro()));
    tiempos(bus, s.ht);
    let ancho = if s.arriba.is_none() { r::MODE_AG_CHANNEL_20MHZ } else { 0 };
    radios(bus, v, r::MODE_AG_BW_MASK, ancho);
}

fn sintonizar_gen2(bus: &dyn Bus, v: &Variante, s: &Sintonia) {
    let subcanal = match s.arriba {
        None => {
            ancho_bb(bus, s);
            m32(bus, r::OFDM0_TX_PSDO_NOISE_WEIGHT, (1 << 30) | (1 << 31), 0);
            0
        }
        Some(arriba) => {
            ancho_bb(bus, s);
            primario(bus, arriba);
            if arriba { 2 } else { 1 }
        }
    };
    let ancho = if s.arriba.is_some() { r::WMAC_TRXPTCL_CTL_BW_40 } else { r::WMAC_TRXPTCL_CTL_BW_20 };
    radios(bus, v, r::MODE_AG_CHANNEL_MASK, u32::from(s.centro()));
    m16(bus, r::WMAC_TRXPTCL_CTL, r::WMAC_TRXPTCL_CTL_BW_MASK, ancho);
    bus.escribir8(r::DATA_SUBCHANNEL, subcanal);
    tiempos(bus, s.ht);
    let rf = if s.arriba.is_some() { r::MODE_AG_BW_40MHZ_8723B } else { r::MODE_AG_BW_20MHZ_8723B };
    radios(bus, v, r::MODE_AG_BW_MASK, rf);
}

fn sintonizar_8188e(bus: &dyn Bus, v: &Variante, s: &Sintonia) {
    match s.arriba {
        None => {
            m8(bus, r::BW_OPMODE, 0, r::BW_OPMODE_20MHZ);
            ancho_bb(bus, s);
        }
        Some(arriba) => {
            m8(bus, r::BW_OPMODE, r::BW_OPMODE_20MHZ, 0);
            let sub = if arriba { r::RSR_RSC_LOWER_SUB_CHANNEL } else { r::RSR_RSC_UPPER_SUB_CHANNEL };
            m32(bus, r::RESPONSE_RATE_SET, r::RSR_RSC_BANDWIDTH_40M, sub);
            ancho_bb(bus, s);
            primario(bus, arriba);
        }
    }
    radios(bus, v, r::MODE_AG_CHANNEL_MASK, u32::from(s.centro()));
    let rf = if s.arriba.is_some() { r::MODE_AG_BW_40MHZ_8723B } else { r::MODE_AG_BW_20MHZ_8723B };
    radios(bus, v, r::MODE_AG_BW_MASK, rf);
}

fn sintonizar_8188f(bus: &dyn Bus, v: &Variante, s: &Sintonia) {
    let doble = s.arriba.is_some();
    let reg = r::RF6052_REG_MODE_AG as u8;
    radios(bus, v, r::MODE_AG_CHANNEL_MASK, u32::from(s.canal));
    esquivar_espurias(bus, s.canal);
    let modo = u32::from(doble);
    m32(bus, r::FPGA0_RF_MODE, r::FPGA_RF_MODE, modo);
    m32(bus, r::FPGA1_RF_MODE, r::FPGA_RF_MODE, modo);
    m32(bus, r::FPGA0_RF_MODE, 1 << 13, (7 << 8) | (1 << 14) | (1 << 12));
    m32(bus, r::OFDM0_TX_PSDO_NOISE_WEIGHT, (1 << 31) | (1 << 30), 0);
    m32(bus, r::OFDM0_TX_PSDO_NOISE_WEIGHT, 1 << 29, 1 << 28);
    m32(bus, r::OFDM0_XA_RX_AFE, 1 << 29, 1 << 28);
    m32(bus, r::OFDM_RX_DFIR, 1 << 19, 0);
    m32(bus, r::OFDM_RX_DFIR, 0x00f0_0000, (1 << 21) | if doble { 1 << 22 } else { 1 << 20 });
    if let Some(arriba) = s.arriba {
        m32(bus, r::CCK0_SYSTEM, r::CCK0_SIDEBAND, if arriba { 0 } else { r::CCK0_SIDEBAND });
        m32(bus, r::DATA_SUBCHANNEL, 0x0f, if arriba { 2 } else { 1 });
        m32(bus, r::RESPONSE_RATE_SET, r::RSR_RSC_BANDWIDTH_40M, 0);
    }
    let ancho = if doble { r::MODE_AG_BW_40MHZ_8723B } else { r::MODE_AG_BW_20MHZ_8723B };
    escribir(bus, v.chip, Camino::A, reg, u32::from(s.centro()) | ancho);
    escribir(bus, v.chip, Camino::A, r::RF6052_REG_RXG_MIX_SWBW as u8, if doble { 0x25 } else { 0x65 });
    escribir(bus, v.chip, Camino::A, r::RF6052_REG_RX_BB2 as u8, if doble { 0x1000 } else { 0 });
    escribir(bus, v.chip, Camino::A, r::RF6052_REG_GAIN_CCA as u8, 0x140);
    escribir(bus, v.chip, Camino::A, r::RF6052_REG_RX_G2 as u8, 0x1c6c);
}

/// El 8188F tiene tonos propios en algunos canales: si el analizador de la
/// banda base los oye, se anula esa subportadora.
fn esquivar_espurias(bus: &dyn Bus, canal: u8) {
    // Frecuencia del analizador y máscaras de la subportadora por canal.
    let (frecuencia, d40, d44, d4c) = match canal {
        5 => (0xfccd, 0x0600_0000, 0, 0),
        6 => (0xfc4d, 0x0000_0600, 0, 0),
        7 => (0xffcd, 0, 0, 0x0600_0000),
        8 => (0xff4d, 0, 0, 0x0000_0380),
        11 => (0xfdcd, 0, 0x0400_0000, 0),
        13 => (0xfccd, 0x0600_0000, 0, 0),
        14 => (0xff9a, 0, 0, 0x0018_0000),
        _ => (0, 0, 0, 0),
    };
    m32(bus, r::OFDM0_RX_D_SYNC_PATH, 0, 0x1f00_0000);
    m32(bus, r::OFDM0_RX_D_SYNC_PATH, 0, 1 << 9);
    if frecuencia != 0 {
        let conmutador = bus.leer32(r::S0S1_PATH_SWITCH);
        let mirar = if conmutador & (1 << 6) != 0 {
            bus.leer32(r::FPGA0_XB_RF_INT_OE) & 0x38 == 1 << 3
        } else {
            conmutador & (1 << 9) == 0
        };
        if mirar {
            let ganancia = bus.leer32(r::OFDM0_XA_AGC_CORE1);
            m32(bus, r::FPGA0_RF_MODE, r::FPGA_RF_MODE_CCK, 0);
            bus.escribir32(r::OFDM0_XA_AGC_CORE1, (ganancia & !r::OFDM0_X_AGC_CORE1_IGI_MASK) | 0x30);
            bus.escribir32(r::FPGA0_ANALOG4, 0xccf0_00c0);
            bus.escribir32(r::FPGA0_PSD_FUNC, frecuencia);
            bus.escribir32(r::FPGA0_PSD_FUNC, 0x0040_0000 | frecuencia);
            pausa_ms(30);
            let anular = bus.leer32(r::FPGA0_PSD_REPORT) >= 0x16;
            bus.escribir32(r::FPGA0_PSD_FUNC, frecuencia);
            bus.escribir32(r::FPGA0_ANALOG4, 0xccc0_00c0);
            m32(bus, r::FPGA0_RF_MODE, 0, r::FPGA_RF_MODE_CCK);
            bus.escribir32(r::OFDM0_XA_AGC_CORE1, ganancia);
            if anular {
                bus.escribir32(r::OFDM1_CSI_FIX_MASK1, d40);
                bus.escribir32(r::OFDM1_CSI_FIX_MASK2, d44);
                bus.escribir32(0x0d48, 0);
                bus.escribir32(0x0d4c, d4c);
                m32(bus, r::OFDM1_CFO_TRACKING, 0, 1 << 28);
                return;
            }
        }
    }
    m32(bus, r::OFDM1_CFO_TRACKING, 1 << 28, 0);
}
