//! Encender y apagar el chip: preparar los pines, correr las secuencias de
//! energía del fabricante y dejar el dominio del MAC en su estado de partida.

use alloc::format;

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::{Via, secuencia};

use crate::chip::Chip;
use crate::equipo::Equipo;
use crate::r88xxa;
use crate::reg;

const SDIO_HSUS: u32 = 0x1025_0086;
const SDIO_HRPWM1: u32 = 0x1025_0080;
const SDIO_HIMR: u32 = 0x1025_0014;
const PCIE_RPWM: u32 = 0x03d9;
const USB_RPWM: u32 = 0xfe58;
const RPWM_TOGGLE: u8 = 1 << 7;
const BLOQUE_ENCENDER: u16 = 20;
const BLOQUE_APAGAR: u16 = 21;

fn pre_sistema(e: &mut Equipo) -> Result<(), Fallo> {
    let es_3081 = e.es_3081();
    let via = e.regs.via();
    let r = &mut e.regs;
    r.e8(reg::RSV_CTRL, 0);
    if !es_3081 {
        let v = if r.l32(reg::SYS_CFG1) & (1 << 24) != 0 { 0xc3 } else { 0x83 };
        r.e8(0x007c, v);
        return r.comprobar("elegir el regulador");
    }
    match via {
        Via::Pcie => r.poner32(reg::HCI_OPT_CTRL, reg::USB_SUS_DIS),
        Via::Sdio => {
            r.quitar8(SDIO_HSUS, 1);
            r.esperar8("la reanudación SDIO", 100_000, SDIO_HSUS, 2, 2)?;
            // Sin las señales de SDIO 3.0: el bus va en su modo común.
            r.quitar8(reg::HCI_OPT_CTRL + 2, reg::SDIO_PAD_E5);
        }
        Via::Usb => {}
    }
    r.poner32(reg::PAD_CTRL1, reg::PAPE_WLBT_SEL | reg::LNAON_WLBT_SEL);
    r.quitar32(reg::LED_CFG, reg::PAPE_SEL_EN | reg::LNAON_SEL_EN);
    r.poner32(reg::GPIO_MUXCFG, reg::WLRFE_4_5_EN);
    r.quitar8(reg::SYS_FUNC_EN, reg::FEN_BB_RSTB | reg::FEN_BB_GLB_RST);
    r.quitar8(reg::RF_CTRL, reg::RF_EN_BITS);
    r.quitar32(reg::WLRF1, reg::WLRF1_BBRF_EN);
    r.comprobar("preparar los pines antes de encender")
}

/// `true` si ya estaba como se pedía y no se hizo nada.
fn conmutar(e: &mut Equipo, encender: bool) -> Result<bool, Fallo> {
    let chip = e.chip();
    let es_3081 = e.es_3081();
    let via = e.regs.via();
    let corte = e.corte;
    let bloque = if encender { BLOQUE_ENCENDER } else { BLOQUE_APAGAR };
    let pasos = e
        .par
        .contenedor()
        .and_then(|c| c.bloque(bloque))
        .ok_or_else(|| Fallo::protocolo(format!("faltan las secuencias de energía de {}", e.par.nombre)))?;
    let r = &mut e.regs;
    // Si el firmware sigue vivo (un arranque anterior), se le avisa que despierte.
    if es_3081 {
        let rpwm_en = match via {
            Via::Pcie => PCIE_RPWM,
            Via::Usb => USB_RPWM,
            Via::Sdio => SDIO_HRPWM1,
        };
        let rpwm = r.l8(rpwm_en);
        if u32::from(r.l16(reg::MCUFW_CTRL)) == reg::FW_LISTO {
            r.e8(rpwm_en, (rpwm ^ RPWM_TOGGLE) & RPWM_TOGGLE);
        }
    }
    let encendido = !(r.l8(reg::CR) == 0xea || (via == Via::Usb && chip != Chip::R8814a && r.l8(reg::SYS_STATUS1 + 1) & 1 != 0));
    if encender == encendido {
        return r.comprobar("mirar si el chip está encendido").map(|()| true);
    }
    let mascara = if via == Via::Sdio { Some(r.l32(SDIO_HIMR)) } else { None };
    if mascara.is_some() {
        r.e32(SDIO_HIMR, 0);
    }
    secuencia::ejecutar(r, pasos, corte, chip == Chip::R8723d)?;
    if encender && via == Via::Usb && matches!(chip, Chip::R8822c | Chip::R8822b | Chip::R8821c) {
        r.quitar8(reg::SYS_STATUS1 + 1, 1);
    }
    if let Some(m) = mascara {
        r.e32(SDIO_HIMR, m);
    }
    r.comprobar("la secuencia de energía")?;
    Ok(false)
}

fn cfg_sistema(e: &mut Equipo) -> Result<(), Fallo> {
    let funciones = e.par.funciones_sys;
    let es_3081 = e.es_3081();
    let r = &mut e.regs;
    if es_3081 {
        r.poner32(reg::CPU_DMEM_CON, reg::WL_PLATFORM_RST | reg::DDMA_EN);
        r.poner8(reg::SYS_FUNC_EN + 1, funciones);
        let v = (r.l8(reg::CR_EXT + 3) & 0xf0) | 0x0c;
        r.e8(reg::CR_EXT + 3, v);
        let fw = r.l32(reg::MCUFW_CTRL);
        if fw != u32::MAX && fw & reg::BOOT_FSPI_EN != 0 {
            r.e32(reg::MCUFW_CTRL, fw & !reg::BOOT_FSPI_EN);
            r.quitar32(reg::GPIO_MUXCFG, reg::FSPI_EN);
        }
    } else {
        r.e8(reg::CR, 0xff);
        espera::pausa_ms(2);
        r.e8(reg::HWSEQ_CTRL, 0x7f);
        espera::pausa_ms(2);
        r.poner8(reg::SYS_CLK_CTRL, 1 << 3);
        r.quitar16(reg::GPIO_MUXCFG, 1 << 12);
        r.e16(reg::CR, 0x02ff);
    }
    r.comprobar("la configuración de sistema")
}

/// Deja el MAC encendido y listo para cargar el firmware. Si estaba encendido
/// (de un arranque anterior) lo apaga antes.
pub fn encender(e: &mut Equipo) -> Result<(), Fallo> {
    if r88xxa::es(e.chip()) {
        return r88xxa::encender(e);
    }
    pre_sistema(e)?;
    if conmutar(e, true)? {
        e.anotar(alloc::string::String::from("el chip ya estaba encendido: se apaga y se vuelve a encender"));
        conmutar(e, false)?;
        pre_sistema(e)?;
        if conmutar(e, true)? {
            return Err(Fallo::protocolo("el chip dice seguir encendido después de apagarlo"));
        }
    }
    cfg_sistema(e)
}

/// GPIO 9, el de `W_DISABLE#`: entrada de los GPIO 8 a 15, su sentido y su modo.
const GPIO_8_15: u32 = 0x0060;
const GPIO_8_15_SENTIDO: u32 = 0x0062;
const GPIO_8_15_MODO: u32 = 0x0063;
const GPIO9: u8 = 1 << 1;

/// El interruptor de radio del equipo (tecla o conmutador): la línea
/// `W_DISABLE#` de la tarjeta, activa en bajo. Solo por PCIe la trae; responde
/// también con el chip apagado. `None` si por esta vía no hay interruptor o el
/// chip no contesta.
pub fn radio_tapada(e: &mut Equipo) -> Option<bool> {
    if e.regs.via() != Via::Pcie {
        return None;
    }
    e.regs.quitar8(GPIO_8_15_MODO, GPIO9);
    e.regs.quitar8(GPIO_8_15_SENTIDO, GPIO9);
    let v = e.regs.l8(GPIO_8_15);
    e.regs.comprobar("leer el interruptor de radio").ok()?;
    // Un bus caído lee todo en uno.
    (v != 0xff).then_some(v & GPIO9 == 0)
}

pub fn apagar(e: &mut Equipo) -> Result<(), Fallo> {
    if r88xxa::es(e.chip()) {
        return r88xxa::apagar(e);
    }
    conmutar(e, false).map(|_| ())
}
