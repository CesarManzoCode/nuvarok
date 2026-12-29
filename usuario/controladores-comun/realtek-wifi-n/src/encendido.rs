//! Encender y apagar el chip: la alimentación pasa de apagado a emulación y de
//! ahí a activo, con esperas a que cada dominio conteste. Los USB siguen los
//! pasos propios de cada chip; las placas PCI y SDIO, las secuencias tabuladas.

use alloc::format;

use controlador::espera::{pausa_ms, pausa_us};
use controlador::fallo::{Causa, Fallo};

use crate::bus::{Bus, TipoBus, esperar, m8, m16, m32};
use crate::chip::{Chip, Variante};
use crate::h2c::H2c;
use crate::regs as r;
use crate::{efuse, firmware, rf, tablas};

/// Los bits de `CR` que dejan andando el DMA, el protocolo y el planificador.
const CR_BASE: u32 = r::CR_HCI_TXDMA_ENABLE
    | r::CR_HCI_RXDMA_ENABLE
    | r::CR_TXDMA_ENABLE
    | r::CR_RXDMA_ENABLE
    | r::CR_PROTOCOL_ENABLE
    | r::CR_SCHEDULE_ENABLE;
const CR_MAC: u32 = r::CR_MAC_TX_ENABLE | r::CR_MAC_RX_ENABLE;
const CR_EXTRA: u32 = r::CR_SECURITY_ENABLE | r::CR_CALTIMER_ENABLE;
/// En `PAD_CTRL1` del 8188E: amplificadores y conmutador de antena como salidas fijas.
const PATAS_8188E: u32 = 0x0008_0808;

/// Espera sobre un registro, mostrando su último valor si vence.
fn hasta(bus: &dyn Bus, que: &str, registro: u16, mascara: u32, valor: u32) -> Result<(), Fallo> {
    let mut leido = 0;
    esperar("", 2000, 10, || {
        leido = bus.leer32(registro);
        leido & mascara == valor
    })
    .map_err(|_| {
        Fallo::nuevo(Causa::PlazoVencido, format!("{}: el registro {:#06x} quedó en {:#010x}", que, registro, leido))
    })
}

/// El dominio de alimentación principal está listo (bit 17 de `APS_FSMCO`).
fn alimentado(bus: &dyn Bus) -> Result<(), Fallo> {
    hasta(bus, "la alimentación no llegó", r::APS_FSMCO, 1 << 17, 1 << 17)
}

/// Pide encender el MAC y espera a que el chip borre el pedido.
fn encender_mac(bus: &dyn Bus) -> Result<(), Fallo> {
    m32(bus, r::APS_FSMCO, 0, r::APS_FSMCO_MAC_ENABLE);
    hasta(bus, "el MAC no se encendió", r::APS_FSMCO, r::APS_FSMCO_MAC_ENABLE, 0)
}

/// Ejecuta una secuencia tabulada en lo que toca a este transporte.
pub(crate) fn secuencia(bus: &dyn Bus, tabla: &[u8]) -> Result<(), Fallo> {
    let interfaz = match bus.tipo() {
        TipoBus::Sdio => 1,
        TipoBus::Usb => 2,
        TipoBus::Pci => 4,
    };
    for p in tablas::pasos(tabla).filter(|p| p.interfaces & interfaz != 0) {
        let local = p.base == 3;
        match p.mandato {
            1 => {
                let v = if local { bus.leer_local8(p.donde) } else { bus.leer8(p.donde) };
                let v = (v & !p.mascara) | (p.valor & p.mascara);
                if local {
                    bus.escribir_local8(p.donde, v);
                } else {
                    bus.escribir8(p.donde, v);
                }
            }
            2 => {
                let mut leido = 0;
                esperar("", 5000, 10, || {
                    leido = if local { bus.leer_local8(p.donde) } else { bus.leer8(p.donde) };
                    leido & p.mascara == p.valor & p.mascara
                })
                .map_err(|_| {
                    Fallo::nuevo(
                        Causa::PlazoVencido,
                        format!("secuencia de encendido: el registro {:#06x} quedó en {:#04x}", p.donde, leido),
                    )
                })?;
            }
            3 => {
                // La pausa va en el campo de dirección; el valor dice la unidad.
                if p.valor == 0 {
                    pausa_us(u64::from(p.donde));
                } else {
                    pausa_ms(u64::from(p.donde));
                }
            }
            _ => {}
        }
    }
    match bus.tomar_error() {
        Some(f) => Err(f.en("secuencia de encendido")),
        None => Ok(()),
    }
}

/// Deja el MAC alimentado, con el DMA y el protocolo encendidos.
pub(crate) fn encender(bus: &dyn Bus, v: &Variante) -> Result<(), Fallo> {
    if v.bus != TipoBus::Usb {
        return encender_tabulado(bus, v);
    }
    match v.chip {
        Chip::R8192C => encender_8192cu(bus, v)?,
        Chip::R8188E => {
            m16(bus, r::APS_FSMCO, r::APS_FSMCO_HW_SUSPEND | r::APS_FSMCO_PCIE, 0);
            alimentado(bus)?;
            m8(bus, r::SYS_FUNC, r::SYS_FUNC_BBRSTB | r::SYS_FUNC_BB_GLB_RSTN, 0);
            m32(bus, r::AFE_XTAL_CTRL, 0, 1 << 23);
            m16(bus, r::APS_FSMCO, r::APS_FSMCO_HW_POWERDOWN, 0);
            m16(bus, r::APS_FSMCO, r::APS_FSMCO_HW_SUSPEND | r::APS_FSMCO_PCIE, 0);
            encender_mac(bus)?;
            m8(bus, r::LPLDO_CTRL, 1 << 4, 0);
            // El apagado deja como salidas fijas las patas del amplificador y del
            // conmutador de antena: vuelven al mando de la banda base (E-449).
            m32(bus, r::PAD_CTRL1, PATAS_8188E, 0);
            bus.escribir8(r::GPIO_PIN_CTRL + 1, 0);
            bus.escribir8(r::GPIO_PIN_CTRL + 2, 0);
            bus.escribir16(r::CR, (CR_BASE | CR_EXTRA) as u16);
        }
        Chip::R8188F => {
            m8(bus, r::APS_FSMCO + 1, (r::APS_FSMCO_PCIE | r::APS_FSMCO_HW_SUSPEND) >> 8, 0);
            m8(bus, 0xc4, 1 << 4, 0);
            m8(bus, r::APS_FSMCO + 1, r::APS_FSMCO_SW_LPS >> 8, 0);
            alimentado(bus)?;
            m8(bus, r::APS_FSMCO + 1, r::APS_FSMCO_HW_POWERDOWN >> 8, 0);
            m8(bus, r::APS_FSMCO + 1, r::APS_FSMCO_HW_SUSPEND >> 8, 0);
            m8(bus, r::APS_FSMCO + 1, 0, r::APS_FSMCO_MAC_ENABLE >> 8);
            hasta(bus, "el MAC no se encendió", r::APS_FSMCO, r::APS_FSMCO_MAC_ENABLE, 0)?;
            bus.escribir8(0x27, 0x35);
            bus.escribir8(r::CR, 0);
            m16(bus, r::CR, 0, CR_BASE | CR_EXTRA);
        }
        Chip::R8192E => encender_8192eu(bus)?,
        Chip::R8723A => {
            bus.escribir8(r::RSV_CTRL, 0);
            desactivado_a_emulacion(bus);
            preparar_8723(bus);
            m8(bus, r::APS_FSMCO + 1, 1 << 2, 0);
            alimentado(bus)?;
            m8(bus, r::APS_FSMCO + 2, 0, 1 << 0);
            m8(bus, r::APS_FSMCO + 1, 1 << 7, 0);
            m8(bus, r::APS_FSMCO + 1, (1 << 3) | (1 << 4), 0);
            encender_mac(bus)?;
            m8(bus, r::LEDCFG2, r::LEDCFG2_DPDT_SELECT, 0);
            m8(bus, r::APS_FSMCO + 2, 0, 1 << 3);
            m16(bus, r::CR, 0, CR_BASE | CR_MAC | CR_EXTRA);
            m32(bus, r::EFUSE_CTRL, 7 << 28, 6 << 28);
        }
        Chip::R8723B => encender_8723bu(bus)?,
    }
    match bus.tomar_error() {
        Some(f) => Err(f.en("encender el chip")),
        None => Ok(()),
    }
}

fn desactivado_a_emulacion(bus: &dyn Bus) {
    m8(bus, r::APS_FSMCO + 1, (1 << 3) | (1 << 7), 0);
    m8(bus, r::GPIO_INTM + 2, 1 << 0, 0);
    m8(bus, r::APS_FSMCO + 1, (1 << 3) | (1 << 4), 0);
}

/// Los primeros pasos a activo que comparten 8723A y 8723B.
fn preparar_8723(bus: &dyn Bus) {
    m8(bus, r::LDOA15_CTRL, 0, r::LDOA15_ENABLE);
    m8(bus, 0x0067, 1 << 4, 0);
    pausa_ms(1);
    m8(bus, r::SYS_ISO_CTRL, r::SYS_ISO_ANALOG_IPS, 0);
}

fn encender_8192cu(bus: &dyn Bus, v: &Variante) -> Result<(), Fallo> {
    esperar("el autocargador del chip no terminó (APS_FSMCO)", 100, 10, || {
        u32::from(bus.leer8(r::APS_FSMCO)) & r::APS_FSMCO_PFM_ALDN != 0
    })?;
    bus.escribir8(r::RSV_CTRL, 0);
    bus.escribir8(r::SPS0_CTRL, 0x2b);
    pausa_us(100);
    if u32::from(bus.leer8(r::LDOV12D_CTRL)) & r::LDOV12D_ENABLE == 0 {
        m8(bus, r::LDOV12D_CTRL, 0, r::LDOV12D_ENABLE);
        pausa_us(100);
        m8(bus, r::SYS_ISO_CTRL, r::SYS_ISO_MD2PP, 0);
    }
    m16(bus, r::APS_FSMCO, 0, r::APS_FSMCO_MAC_ENABLE);
    esperar("el MAC no se encendió", 1000, 10, || u32::from(bus.leer16(r::APS_FSMCO)) & r::APS_FSMCO_MAC_ENABLE == 0)?;
    bus.escribir16(r::APS_FSMCO, (r::APS_FSMCO_HW_SUSPEND | r::APS_FSMCO_ENABLE_POWERDOWN | r::APS_FSMCO_PFM_ALDN) as u16);
    m16(bus, r::SYS_ISO_CTRL, r::SYS_ISO_DIOR, 0);
    m8(bus, r::APSD_CTRL, r::APSD_CTRL_OFF, 0);
    esperar("el chip no salió del apagado automático", 200, 10, || {
        u32::from(bus.leer8(r::APSD_CTRL)) & r::APSD_CTRL_OFF_STATUS == 0
    })?;
    m16(bus, r::CR, 0, CR_BASE | CR_MAC);
    bus.escribir8(0xfe10, 0x19);
    if v.alta_potencia {
        m32(bus, r::FPGA0_XCD_RF_PARM, 1 << 1, 0);
    }
    Ok(())
}

fn encender_8192eu(bus: &dyn Bus) -> Result<(), Fallo> {
    if bus.leer32(r::SYS_CFG) & r::SYS_CFG_SPS_LDO_SEL != 0 {
        bus.escribir8(r::LDO_SW_CTRL, 0xc3);
    } else {
        m32(bus, r::R8192E_LDOV12_CTRL, 0x00f0_0000, 0x0050_0000);
        bus.escribir8(r::LDO_SW_CTRL, 0x83);
    }
    // Ajuste del cristal y de su parte analógica.
    m8(bus, r::AFE_PLL_CTRL, 0x04, 0);
    m32(bus, r::AFE_CTRL4, 0x0000_0380, 0);
    m8(bus, r::AFE_PLL_CTRL, 0x40, 0);
    m32(bus, r::AFE_CTRL4, 0x0020_0000, 0);
    m8(bus, r::APS_FSMCO + 1, (1 << 3) | (1 << 4), 0);
    m8(bus, r::APS_FSMCO + 1, 1 << 7, 0);
    m8(bus, r::APS_FSMCO + 1, 1 << 2, 0);
    m8(bus, r::APS_FSMCO + 1, (1 << 3) | (1 << 4), 0);
    alimentado(bus)?;
    m8(bus, r::APS_FSMCO + 2, 0, 1 << 0);
    encender_mac(bus)?;
    bus.escribir16(r::CR, 0);
    m16(bus, r::CR, 0, CR_BASE | CR_MAC | CR_EXTRA);
    Ok(())
}

fn encender_8723bu(bus: &dyn Bus) -> Result<(), Fallo> {
    desactivado_a_emulacion(bus);
    preparar_8723(bus);
    m32(bus, r::APS_FSMCO, r::APS_FSMCO_SW_LPS, 0);
    alimentado(bus)?;
    m32(bus, r::APS_FSMCO, 0, r::APS_FSMCO_WLON_RESET);
    m32(bus, r::APS_FSMCO, r::APS_FSMCO_HW_POWERDOWN, 0);
    m32(bus, r::APS_FSMCO, r::APS_FSMCO_HW_SUSPEND | r::APS_FSMCO_PCIE, 0);
    encender_mac(bus)?;
    m8(bus, r::AFE_MISC, 0, r::AFE_MISC_WL_XTAL_CTRL);
    m8(bus, r::GPIO_INTM + 1, 0, 1 << 1);
    m8(bus, r::GPIO_IO_SEL_2 + 1, 0, 1 << 1);
    m8(bus, r::GPIO_IO_SEL_2, 1 << 1, 0);
    m8(bus, r::HSIMR, 0, 1 << 0);
    m8(bus, r::HSIMR + 2, 0, 1 << 1);
    m8(bus, r::MULTI_FUNC_CTRL, 0, r::MULTI_WIFI_HW_ROF_EN);
    m8(bus, r::MULTI_FUNC_CTRL + 1, 0, 1 << 6);
    m16(bus, r::CR, 0, CR_BASE | CR_MAC | CR_EXTRA);
    bus.escribir8(r::PAD_CTRL1 + 3, 0x20);
    m16(bus, r::SYS_FUNC, 0, r::SYS_FUNC_BBRSTB | r::SYS_FUNC_BB_GLB_RSTN);
    bus.escribir8(r::BT_CONTROL_8723BU + 1, 0x18);
    bus.escribir8(r::WLAN_ACT_CONTROL_8723B, 0x04);
    bus.escribir32(r::S0S1_PATH_SWITCH, 0);
    bus.escribir8(0xfe08, 0x01);
    m16(bus, r::PWR_DATA, 0, r::PWR_DATA_EEPRPAD_RFE_CTRL_EN);
    m32(bus, r::LEDCFG0, 0, r::LEDCFG0_DPDT_SELECT);
    m8(bus, r::PAD_CTRL1, r::PAD_CTRL1_SW_DPDT_SEL_DATA, 0);
    Ok(())
}

fn encender_tabulado(bus: &dyn Bus, v: &Variante) -> Result<(), Fallo> {
    let pci = v.bus == TipoBus::Pci;
    if pci && v.chip == Chip::R8192C {
        encender_8192ce(bus)?;
    } else {
        let Some(tabla) = tablas::secuencia(v.chip, v.bus, true) else {
            return Err(Fallo::no_soportado("el encendido de este chip por este transporte"));
        };
        if pci && v.chip == Chip::R8188E {
            // Reloj de salida del cristal.
            m8(bus, 0x007c, 1 << 0, 0);
        }
        if pci && v.chip == Chip::R8192E {
            ajustar_analogico_8192ee(bus);
        }
        // Sin esto el chip no deja escribir sus registros de alimentación.
        bus.escribir8(r::RSV_CTRL, 0);
        if pci && matches!(v.chip, Chip::R8188E | Chip::R8723B) {
            m8(bus, r::APS_FSMCO + 1, 1 << 7, 0);
        }
        secuencia(bus, tabla)?;
        if pci {
            despues_de_la_secuencia(bus, v.chip)?;
        }
    }
    if pci {
        // DMA, protocolo, planificador, MAC y cifrado.
        if v.chip != Chip::R8192C {
            m8(bus, r::SYS_CLKR, 0, 1 << 3);
            m8(bus, r::GPIO_MUXCFG + 1, 1 << 4, 0);
        }
        if v.chip == Chip::R8188E {
            bus.escribir8(0x0367, 0x80);
        }
        bus.escribir16(r::CR, 0x02ff);
        if matches!(v.chip, Chip::R8188E | Chip::R8723A) {
            bus.escribir8(r::CR + 1, 0x06);
        }
    } else {
        bus.escribir16(r::CR, 0);
        m16(bus, r::CR, 0, CR_BASE | CR_MAC | CR_EXTRA);
    }
    match bus.tomar_error() {
        Some(f) => Err(f.en("encender el chip")),
        None => Ok(()),
    }
}

/// Lo que cada placa PCI Express pide tras su secuencia.
fn despues_de_la_secuencia(bus: &dyn Bus, chip: Chip) -> Result<(), Fallo> {
    match chip {
        Chip::R8188E => {
            m8(bus, r::APS_FSMCO, 0, 1 << 4);
            m8(bus, 0x0302, 0, 1 << 2);
            m8(bus, 0x0369, 0, 1 << 7);
            m8(bus, 0x0079, 0, 1 << 1);
        }
        Chip::R8723B => {
            m8(bus, r::MULTI_FUNC_CTRL, 0, 1 << 3);
            m8(bus, r::APS_FSMCO, 0, 1 << 4);
            bus.escribir8(r::CR, 0xff);
            pausa_ms(2);
            m8(bus, r::HWSEQ_CTRL, 0, 0x7f);
            pausa_ms(2);
            if bus.leer8(r::SYS_CFG + 3) & 1 != 0 {
                m8(bus, 0x007c, 0, 1 << 6);
            }
        }
        Chip::R8192E => {
            bus.escribir8(r::CR, 0xff);
            pausa_ms(2);
            bus.escribir8(r::HWSEQ_CTRL, 0x7f);
            pausa_ms(2);
        }
        Chip::R8723A => {
            m8(bus, 0x0302, 0, 1 << 4);
            m8(bus, 0x0369, 0, 1 << 7);
            // La capa física de PCI Express se programa por un puerto aparte,
            // que se comprueba leyendo lo escrito.
            let mut leido = 0;
            for _ in 0..100 {
                bus.escribir16(0x0358, 0x005e);
                pausa_us(100);
                bus.escribir16(0x0356, 0xc280);
                bus.escribir16(0x0354, 0xc290);
                bus.escribir16(0x0358, 0x003e);
                pausa_us(100);
                bus.escribir16(0x0358, 0x005e);
                pausa_us(100);
                leido = bus.leer16(0x0356);
                if leido == 0xc290 {
                    break;
                }
            }
            if leido != 0xc290 {
                return Err(Fallo::nuevo(
                    Causa::PlazoVencido,
                    format!("la capa física de PCI Express no quedó programada ({:#06x})", leido),
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

/// El 8192EE ajusta reguladores y cristal antes de encenderse.
fn ajustar_analogico_8192ee(bus: &dyn Bus) {
    bus.escribir8(r::RSV_CTRL, 0);
    if bus.leer32(r::SYS_CFG) & (1 << 24) != 0 {
        bus.escribir8(0x007c, 0xc3);
    } else {
        m8(bus, 0x0016, 0, (1 << 4) | (1 << 6));
        bus.escribir8(0x007c, 0x83);
    }
    m8(bus, 0x0028, 0x04, 0);
    m32(bus, 0x0078, 0x0000_0380, 0);
    m8(bus, 0x0028, 0x40, 0);
    m32(bus, 0x0078, 0x0020_0000, 0);
}

/// El 8192CE no usa secuencias tabuladas.
fn encender_8192ce(bus: &dyn Bus) -> Result<(), Fallo> {
    bus.escribir8(r::RSV_CTRL, 0);
    bus.escribir8(r::SPS0_CTRL, 0x2b);
    bus.escribir8(r::AFE_XTAL_CTRL, 0x0f);
    m8(bus, r::APS_FSMCO + 1, 0, 1 << 0);
    pausa_us(2);
    esperar("el MAC no se encendió", 1000, 50, || bus.leer8(r::APS_FSMCO + 1) & 1 == 0)?;
    bus.escribir16(r::APS_FSMCO, 0x1012);
    bus.escribir8(r::SYS_ISO_CTRL + 1, 0x82);
    pausa_us(2);
    Ok(())
}

fn apagar_8192ce(bus: &dyn Bus, v: &Variante) {
    bus.escribir8(r::TXPAUSE, 0xff);
    rf::escribir(bus, v.chip, rf::Camino::A, 0, 0);
    bus.escribir8(r::RF_CTRL, 0);
    bus.escribir8(r::APSD_CTRL, 0x40);
    bus.escribir8(r::SYS_FUNC, 0xe2);
    bus.escribir8(r::SYS_FUNC, 0xe0);
    if u32::from(bus.leer8(r::MCU_FW_DL)) & r::MCU_FW_RAM_SEL != 0 {
        firmware::detener(bus);
    }
    bus.escribir8(r::SYS_FUNC + 1, 0x51);
    bus.escribir8(r::MCU_FW_DL, 0);
    bus.escribir32(r::GPIO_PIN_CTRL, 0);
    let p = u32::from(bus.leer8(r::GPIO_PIN_CTRL));
    bus.escribir32(r::GPIO_PIN_CTRL, 0x00ff_0000 | (p << 8));
    bus.escribir16(r::GPIO_PIN_CTRL + 2, 0x0790);
    bus.escribir16(r::LEDCFG0, 0x8080);
    bus.escribir8(r::AFE_PLL_CTRL, 0x80);
    if !(v.umc && v.corte == 1) {
        bus.escribir8(r::SPS0_CTRL, 0x23);
    }
    bus.escribir32(r::AFE_XTAL_CTRL, 0x0e);
    bus.escribir8(r::RSV_CTRL, 0x0e);
    bus.escribir8(r::APS_FSMCO + 1, 0x10);
}

/// Vacía las colas y detiene el DMA antes de apagar.
fn vaciar_fifo(bus: &dyn Bus) {
    bus.escribir8(r::TXPAUSE, 0xff);
    m32(bus, r::RXPKT_NUM, 0, r::RXPKT_NUM_RW_RELEASE_EN);
    let _ = esperar("", 100, 10, || bus.leer32(r::RXPKT_NUM) & r::RXPKT_NUM_RXDMA_IDLE != 0);
    bus.escribir16(r::RQPN_NPQ, 0);
    bus.escribir32(r::RQPN, 0x8000_0000);
    pausa_ms(2);
}

/// De activo a bajo consumo: para el planificador y la banda base.
fn a_reposo(bus: &dyn Bus, chip: Chip) {
    if chip == Chip::R8188F {
        m8(bus, r::FTIMR + 1, 0, r::IMR0_CPWM >> 8);
    }
    bus.escribir8(r::TXPAUSE, if chip == Chip::R8188E { 0x7f } else { 0xff });
    let pendiente = if matches!(chip, Chip::R8723A | Chip::R8723B) { 0x05f8 } else { r::SCH_TX_CMD };
    let _ = esperar("", 100, 10, || bus.leer32(pendiente) == 0);
    m8(bus, r::SYS_FUNC, r::SYS_FUNC_BBRSTB, 0);
    pausa_us(2);
    match chip {
        // Lo que se pone no puede incluir los bits 6 y 7: son el envío y la recepción del MAC.
        Chip::R8188E => m16(bus, r::CR, CR_MAC | r::CR_SECURITY_ENABLE, 0xff & !CR_MAC),
        Chip::R8188F => {
            m8(bus, r::SYS_FUNC, r::SYS_FUNC_BB_GLB_RSTN, 0);
            m16(bus, r::CR, CR_MAC | r::CR_SECURITY_ENABLE, 0x3f);
        }
        Chip::R8192E => {
            m8(bus, r::SYS_FUNC, r::SYS_FUNC_BB_GLB_RSTN, 0);
            m16(bus, r::CR, 0x00ff, r::CR_HCI_TXDMA_ENABLE | r::CR_HCI_RXDMA_ENABLE);
            m16(bus, r::CR, r::CR_SECURITY_ENABLE, 0);
        }
        _ => {
            m8(bus, r::SYS_FUNC, r::SYS_FUNC_BB_GLB_RSTN, 0);
            bus.escribir8(r::CR, (r::CR_HCI_TXDMA_ENABLE | r::CR_HCI_RXDMA_ENABLE) as u8);
            m8(bus, r::CR + 1, 1 << 1, 0);
        }
    }
    m8(bus, r::DUAL_TSF_RST, 0, r::DUAL_TSF_TX_OK);
}

fn detener_microcontrolador(bus: &dyn Bus) {
    if u32::from(bus.leer8(r::MCU_FW_DL)) & r::MCU_FW_RAM_SEL != 0 {
        firmware::detener(bus);
    }
    m16(bus, r::SYS_FUNC, r::SYS_FUNC_CPU_ENABLE, 0);
    bus.escribir8(r::MCU_FW_DL, 0);
}

/// Pide apagar el MAC (bit 9 de `APS_FSMCO`) y espera a que termine.
fn apagar_mac(bus: &dyn Bus) {
    m8(bus, r::APS_FSMCO + 1, 0, 1 << 1);
    let _ = esperar("", 500, 10, || bus.leer8(r::APS_FSMCO + 1) & (1 << 1) == 0);
}

/// Apaga el chip. Si falla a medias queda lo más apagado que se pudo.
pub(crate) fn apagar(bus: &dyn Bus, v: &Variante) {
    if v.bus == TipoBus::Pci && v.chip == Chip::R8192C {
        apagar_8192ce(bus, v);
        return;
    }
    if v.bus != TipoBus::Usb {
        vaciar_fifo(bus);
        bus.escribir8(r::RF_CTRL, 0);
        detener_microcontrolador(bus);
        if let Some(tabla) = tablas::secuencia(v.chip, v.bus, false) {
            let _ = secuencia(bus, tabla);
        }
        if v.bus == TipoBus::Pci {
            // Vuelve a proteger los registros de alimentación.
            bus.escribir8(r::RSV_CTRL, 0x0e);
        }
        return;
    }
    match v.chip {
        Chip::R8192C => apagar_8192cu(bus, v),
        Chip::R8188E => {
            vaciar_fifo(bus);
            m8(bus, r::TX_REPORT_CTRL, r::TX_REPORT_CTRL_TIMER_ENABLE, 0);
            bus.escribir8(r::RF_CTRL, 0);
            a_reposo(bus, v.chip);
            detener_microcontrolador(bus);
            m8(bus, r::R32K_CTRL, 1 << 0, 0);
            m8(bus, r::RF_CTRL, r::RF_ENABLE, 0);
            m8(bus, r::LPLDO_CTRL, 0, 1 << 4);
            m32(bus, r::AFE_XTAL_CTRL, 0, 1 << 23);
            m16(bus, r::APS_FSMCO, r::APS_FSMCO_PCIE, r::APS_FSMCO_HW_SUSPEND);
            bus.escribir8(r::APS_FSMCO + 3, 0);
            m8(bus, r::GPIO_MUXCFG + 1, 1 << 4, 0);
            m8(bus, 0xfe10, 0, 1 << 4);
            m8(bus, r::RSV_CTRL + 1, 1 << 3, 0);
            m8(bus, r::RSV_CTRL + 1, 0, 1 << 3);
            let p = bus.leer8(r::GPIO_PIN_CTRL);
            bus.escribir8(r::GPIO_PIN_CTRL + 1, p);
            bus.escribir8(r::GPIO_PIN_CTRL + 2, 0xff);
            let s = bus.leer8(r::GPIO_IO_SEL);
            bus.escribir8(r::GPIO_IO_SEL, s << 4);
            m8(bus, r::GPIO_IO_SEL + 1, 0, 0x0f);
            bus.escribir32(r::PAD_CTRL1, PATAS_8188E);
            bus.escribir8(r::RSV_CTRL, 0);
            bus.escribir32(r::GPIO_MUXCFG, 0);
        }
        Chip::R8188F => {
            vaciar_fifo(bus);
            m16(bus, r::GPIO_MUXCFG, 1 << 12, 0);
            bus.escribir32(r::HISR0, 0xffff_ffff);
            bus.escribir32(r::HISR1, 0xffff_ffff);
            m8(bus, r::TX_REPORT_CTRL, r::TX_REPORT_CTRL_TIMER_ENABLE, 0);
            bus.escribir8(r::RF_CTRL, 0);
            if u32::from(bus.leer8(r::MCU_FW_DL)) & r::MCU_FW_RAM_SEL != 0 {
                firmware::detener(bus);
            }
            a_reposo(bus, v.chip);
            m16(bus, r::SYS_FUNC, r::SYS_FUNC_CPU_ENABLE, 0);
            bus.escribir8(r::MCU_FW_DL, 0);
            bus.escribir8(r::RF_CTRL, 0);
            m8(bus, 0x4e, 1 << 7, 0);
            bus.escribir8(0x27, 0x34);
            m8(bus, r::APS_FSMCO + 1, 0, r::APS_FSMCO_MAC_OFF >> 8);
            let _ = hasta(bus, "apagar el MAC", r::APS_FSMCO, r::APS_FSMCO_MAC_OFF, 0);
            m8(bus, r::APS_FSMCO + 1, r::APS_FSMCO_PCIE >> 8, r::APS_FSMCO_HW_SUSPEND >> 8);
            m8(bus, 0xc4, 0, 1 << 4);
        }
        Chip::R8192E => {
            vaciar_fifo(bus);
            m8(bus, r::TX_REPORT_CTRL, r::TX_REPORT_CTRL_TIMER_ENABLE, 0);
            bus.escribir8(r::RF_CTRL, 0);
            a_reposo(bus, v.chip);
            detener_microcontrolador(bus);
            firmware::reiniciar_8051(bus, v.chip);
            m8(bus, r::RF_CTRL, r::RF_ENABLE, 0);
            m8(bus, r::LEDCFG2, r::LEDCFG2_DPDT_SELECT, 0);
            apagar_mac(bus);
            m8(bus, r::APS_FSMCO + 1, 1 << 4, 1 << 3);
        }
        Chip::R8723A => {
            vaciar_fifo(bus);
            a_reposo(bus, v.chip);
            bus.escribir8(r::RF_CTRL, 0);
            detener_microcontrolador(bus);
            bus.escribir8(r::RF_CTRL, 0);
            m8(bus, r::LEDCFG2, r::LEDCFG2_DPDT_SELECT, 0);
            apagar_mac(bus);
            m8(bus, r::SYS_ISO_CTRL, 0, r::SYS_ISO_ANALOG_IPS);
            m8(bus, r::LDOA15_CTRL, r::LDOA15_ENABLE, 0);
            bus.escribir8(r::APS_FSMCO + 3, 0x20);
            m8(bus, r::APS_FSMCO + 1, 1 << 4, 1 << 3);
            m8(bus, r::APS_FSMCO + 1, 0, 1 << 7);
            m8(bus, r::GPIO_INTM + 2, 0, 1 << 0);
            m8(bus, r::RSV_CTRL + 1, 1 << 0, 0);
            m8(bus, r::RSV_CTRL + 1, 0, 1 << 0);
            bus.escribir8(r::RSV_CTRL, 0x0e);
        }
        Chip::R8723B => {
            vaciar_fifo(bus);
            m8(bus, r::TX_REPORT_CTRL, r::TX_REPORT_CTRL_TIMER_ENABLE, 0);
            bus.escribir16(r::CR, 0);
            a_reposo(bus, v.chip);
            detener_microcontrolador(bus);
            bus.escribir8(r::RF_CTRL, 0);
            m16(bus, r::GPIO_INTM, r::GPIO_INTM_EDGE_TRIG_IRQ, 0);
            m32(bus, r::APS_FSMCO, 0, r::APS_FSMCO_WLON_RESET);
            apagar_mac(bus);
            m8(bus, r::AFE_MISC, r::AFE_MISC_WL_XTAL_CTRL, 0);
            m8(bus, r::SYS_ISO_CTRL, 0, r::SYS_ISO_ANALOG_IPS);
            m8(bus, r::LDOA15_CTRL, r::LDOA15_ENABLE, 0);
            m8(bus, r::APS_FSMCO + 1, 0, 1 << 3);
            m8(bus, r::GPIO_INTM + 2, 0, 1 << 0);
        }
    }
}

fn apagar_8192cu(bus: &dyn Bus, v: &Variante) {
    if v.alta_potencia {
        m32(bus, r::FPGA0_XCD_RF_PARM, 0, 1 << 1);
    }
    bus.escribir8(r::TXPAUSE, 0xff);
    let ac = rf::leer(bus, rf::Camino::A, r::RF6052_REG_AC as u8);
    rf::escribir(bus, v.chip, rf::Camino::A, r::RF6052_REG_AC as u8, ac & !0xff);
    m8(bus, r::APSD_CTRL, 0, r::APSD_CTRL_OFF);
    m32(bus, r::FPGA0_XCD_RF_PARM, 0, r::FPGA0_RF_PARM_CLK_GATE);
    bus.escribir8(r::SYS_FUNC, (r::SYS_FUNC_USBA | r::SYS_FUNC_USBD | r::SYS_FUNC_BB_GLB_RSTN) as u8);
    bus.escribir8(r::SYS_FUNC, (r::SYS_FUNC_USBA | r::SYS_FUNC_USBD) as u8);
    if u32::from(bus.leer8(r::MCU_FW_DL)) & r::MCU_FW_DL_READY != 0 {
        bus.escribir8(r::MCU_FW_DL, 0);
        bus.escribir8(r::FWIMR, 0x20);
        bus.escribir8(r::HMTFR + 3, 0x20);
        if esperar("", 100, 50, || u32::from(bus.leer16(r::SYS_FUNC)) & r::SYS_FUNC_CPU_ENABLE == 0).is_err() {
            bus.escribir8(r::SYS_FUNC + 1, ((r::SYS_FUNC_HWPDN | r::SYS_FUNC_ELDR) >> 8) as u8);
            pausa_ms(10);
        }
    }
    bus.escribir8(r::SYS_FUNC + 1, ((r::SYS_FUNC_HWPDN | r::SYS_FUNC_ELDR | r::SYS_FUNC_CPU_ENABLE) >> 8) as u8);
    bus.escribir16(r::GPIO_PIN_CTRL + 2, 0);
    let p = bus.leer32(r::GPIO_PIN_CTRL) & 0xffff_00ff;
    bus.escribir32(r::GPIO_PIN_CTRL, p | ((p & 0xff) << 8) | 0x00ff_0000);
    bus.escribir8(r::GPIO_MUXCFG + 3, 0);
    let g = bus.leer16(r::GPIO_MUXCFG + 2) & 0xff0f;
    bus.escribir16(r::GPIO_MUXCFG + 2, g | ((g & 0x000f) << 4) | 0x0780);
    bus.escribir8(r::SPS0_CTRL, if v.umc && v.corte == 1 { 0x23 | 0x08 } else { 0x23 });
    bus.escribir16(r::APS_FSMCO, (r::APS_FSMCO_HOST | r::APS_FSMCO_HW_SUSPEND | r::APS_FSMCO_PFM_ALDN) as u16);
    bus.escribir8(r::RSV_CTRL, 0x0e);
}

/// Los arreglos del DMA USB de cada generación.
pub(crate) fn arreglos_usb(bus: &dyn Bus, v: &Variante) {
    if v.bus != TipoBus::Usb {
        return;
    }
    match v.chip {
        Chip::R8192C | Chip::R8723A => {
            let poner = |a: u8, b: u8| {
                bus.escribir8(0xfe40, a);
                bus.escribir8(0xfe41, b);
                bus.escribir8(0xfe42, 0x80);
            };
            poner(0xe0, 0x8d);
            bus.escribir32(r::TXDMA_OFFSET_CHK, 0x00fd_0320);
            if v.corte != 0 || !v.umc {
                poner(0xe6, 0x94);
                poner(0xe0, 0x19);
                poner(0xe5, 0x91);
                poner(0xe2, 0x81);
            }
        }
        Chip::R8188E | Chip::R8188F => {
            m16(bus, r::CR, 0, CR_MAC);
            m32(bus, r::TXDMA_OFFSET_CHK, 0, r::TXDMA_OFFSET_DROP_DATA_EN);
            if v.chip == Chip::R8188E {
                bus.escribir8(r::EARLY_MODE_CONTROL_8188E + 3, 0x01);
            }
        }
        Chip::R8192E | Chip::R8723B => m32(bus, r::TXDMA_OFFSET_CHK, 0, r::TXDMA_OFFSET_DROP_DATA_EN),
    }
}

/// Enciende la radio con la banda base ya programada.
pub(crate) fn encender_radio(bus: &dyn Bus, v: &Variante, h2c: &mut H2c) -> Result<(), Fallo> {
    let camino_a = r::OFDM_RF_PATH_RX_A | r::OFDM_RF_PATH_TX_A;
    match v.chip {
        Chip::R8192C | Chip::R8723A => {
            m8(bus, r::SPS0_CTRL, 0, (1 << 0) | (1 << 3));
            let dos = v.radios == 2;
            let quita = if dos { (3 << 4) | (3 << 20) } else { 3 << 4 };
            let pone = if dos { (1 << 3) | (1 << 19) } else { 1 << 3 };
            m32(bus, r::FPGA0_XAB_RF_PARM, quita, pone);
            let tx = if v.tx == 2 {
                r::OFDM_RF_PATH_TX_A | r::OFDM_RF_PATH_TX_B
            } else if v.chip == Chip::R8192C && v.radios == 2 {
                r::OFDM_RF_PATH_TX_B
            } else {
                r::OFDM_RF_PATH_TX_A
            };
            m32(bus, r::OFDM0_TRX_PATH_ENABLE, r::OFDM_RF_PATH_TX_MASK, tx);
            m32(bus, r::FPGA0_RF_MODE, r::FPGA_RF_MODE_JAPAN, 0);
            bus.escribir32(r::RX_WAIT_CCA, if dos { 0x63db_25a0 } else { 0x631b_25a0 });
            rf::escribir(bus, v.chip, rf::Camino::A, r::RF6052_REG_AC as u8, 0x32d95);
            if dos {
                rf::escribir(bus, v.chip, rf::Camino::B, r::RF6052_REG_AC as u8, 0x32d95);
            }
        }
        Chip::R8188E => {
            bus.escribir8(r::RF_CTRL, (r::RF_ENABLE | r::RF_RSTB | r::RF_SDMRSTB) as u8);
            m32(bus, r::OFDM0_TRX_PATH_ENABLE, r::OFDM_RF_PATH_RX_MASK | r::OFDM_RF_PATH_TX_MASK, camino_a);
        }
        Chip::R8188F => {
            // La fábrica deja en el eFuse físico una corrección de ganancia.
            let t = efuse::byte(bus, r::PPG_BB_GAIN_2G_TXA_OFFSET_8188F as u16)?;
            if t != 0xff {
                let g = u32::from(t) & r::PPG_BB_GAIN_2G_TX_OFFSET_MASK;
                let (sube, magnitud) = if g == r::PPG_BB_GAIN_2G_TX_OFFSET_MASK {
                    (false, 0)
                } else {
                    (g & 1 == 0, g >> 1)
                };
                let campo = magnitud | if sube && magnitud != 0 { 1 << 5 } else { 0 };
                let reg = r::RF6052_REG_UNKNOWN_55 as u8;
                let actual = rf::leer(bus, rf::Camino::A, reg);
                rf::escribir(bus, v.chip, rf::Camino::A, reg, (actual & !0xfc000) | (campo << 14));
            }
            bus.escribir8(r::RF_CTRL, (r::RF_ENABLE | r::RF_RSTB | r::RF_SDMRSTB) as u8);
            m32(bus, r::OFDM0_TRX_PATH_ENABLE, r::OFDM_RF_PATH_RX_MASK | r::OFDM_RF_PATH_TX_MASK, camino_a);
        }
        Chip::R8192E => {
            m32(bus, r::RX_WAIT_CCA, 0, (1 << 22) | (1 << 23));
            m8(bus, r::GPIO_MUXCFG, 0, 1 << 5);
            bus.escribir8(r::WLAN_ACT_CONTROL_8723B, 0x04);
            m32(bus, r::PWR_DATA, 0, r::PWR_DATA_EEPRPAD_RFE_CTRL_EN);
            m32(bus, r::RFE_BUFFER, 0, (1 << 0) | (1 << 1));
            bus.escribir8(r::RFE_CTRL_ANTA_SRC, 0x77);
            m32(bus, r::LEDCFG0, 1 << 24, 1 << 23);
            m8(bus, r::PAD_CTRL1, 1 << 0, 0);
        }
        Chip::R8723B => encender_radio_8723b(bus, v, h2c)?,
    }
    bus.escribir8(r::TXPAUSE, 0);
    match bus.tomar_error() {
        Some(f) => Err(f.en("encender la radio")),
        None => Ok(()),
    }
}

/// El 8723B comparte antena con el Bluetooth: se le dice al microcontrolador
/// que la antena es del WiFi y se anulan las tablas de convivencia.
fn encender_radio_8723b(bus: &dyn Bus, v: &Variante, h2c: &mut H2c) -> Result<(), Fallo> {
    m32(bus, r::RX_WAIT_CCA, 0, (1 << 22) | (1 << 23));
    bus.escribir8(0x0790, 0x05);
    bus.escribir8(0x0778, 0x01);
    m8(bus, r::GPIO_MUXCFG, 0, 1 << 5);
    rf::escribir(bus, v.chip, rf::Camino::A, r::RF6052_REG_IQADJ_G1 as u8, 0x780);
    // Registro 0x3c del Bluetooth, por mandato al microcontrolador: dos pasos.
    h2c.enviar(bus, &[r::H2C_8723B_BT_MP_OPER as u8, 0x00, r::BT_MP_OP_WRITE_REG_VALUE as u8, 0x15, 0])?;
    h2c.enviar(bus, &[r::H2C_8723B_BT_MP_OPER as u8, 0x10, r::BT_MP_OP_WRITE_REG_VALUE as u8, 0, 0x3c])?;
    h2c.enviar(bus, &[r::H2C_8723B_BT_GRANT as u8, 0])?;
    bus.escribir8(r::WLAN_ACT_CONTROL_8723B, 0x0c);
    m8(bus, 0x0067, 0, 1 << 5);
    m32(bus, r::PWR_DATA, 0, r::PWR_DATA_EEPRPAD_RFE_CTRL_EN);
    bus.escribir8(0x0974, 0xff);
    m32(bus, r::RFE_BUFFER, 0, (1 << 0) | (1 << 1));
    bus.escribir8(r::RFE_CTRL_ANTA_SRC, 0x77);
    m32(bus, r::LEDCFG0, 1 << 24, 1 << 23);
    m8(bus, r::PAD_CTRL1, 1 << 0, 0);
    h2c.enviar(bus, &[r::H2C_8723B_ANT_SEL_RSV as u8, 1, 0])?;
    bus.escribir32(r::S0S1_PATH_SWITCH, 0x80);
    h2c.enviar(bus, &[r::H2C_8723B_B_TYPE_TDMA as u8, 0x08, 0, 0, 0, 0])?;
    bus.escribir32(r::BT_COEX_TABLE1, 0x5555_5555);
    bus.escribir32(r::BT_COEX_TABLE2, 0x5555_5555);
    bus.escribir32(r::BT_COEX_TABLE3, 0x00ff_ffff);
    bus.escribir8(r::BT_COEX_TABLE4, 0x03);
    h2c.enviar(bus, &[r::H2C_8723B_BT_INFO as u8, 1])?;
    h2c.enviar(bus, &[r::H2C_8723B_BT_IGNORE_WLANACT as u8, 0])
}

/// Deja la radio callada sin apagar el chip.
pub(crate) fn apagar_radio(bus: &dyn Bus, v: &Variante) {
    bus.escribir8(r::TXPAUSE, 0xff);
    match v.chip {
        Chip::R8192C | Chip::R8723A => {
            let dos = v.radios == 2;
            let quita = if dos { (7 << 3) | (7 << 19) } else { 7 << 3 };
            m32(bus, r::FPGA0_XAB_RF_PARM, quita, 0);
            m32(bus, r::OFDM0_TRX_PATH_ENABLE, r::OFDM_RF_PATH_TX_MASK, 0);
            m32(bus, r::FPGA0_RF_MODE, 0, r::FPGA_RF_MODE_JAPAN);
            bus.escribir32(r::RX_WAIT_CCA, if dos { 0x00db_25a0 } else { 0x001b_25a0 });
            rf::escribir(bus, v.chip, rf::Camino::A, r::RF6052_REG_AC as u8, 0);
            if dos {
                rf::escribir(bus, v.chip, rf::Camino::B, r::RF6052_REG_AC as u8, 0);
            }
            m8(bus, r::SPS0_CTRL, (1 << 0) | (1 << 3), 0);
        }
        Chip::R8188E | Chip::R8188F => {
            m32(bus, r::OFDM0_TRX_PATH_ENABLE, r::OFDM_RF_PATH_TX_MASK, 0);
            rf::escribir(bus, v.chip, rf::Camino::A, r::RF6052_REG_AC as u8, 0);
        }
        Chip::R8192E | Chip::R8723B => m32(bus, r::RX_WAIT_CCA, (1 << 22) | (1 << 23), 0),
    }
}
