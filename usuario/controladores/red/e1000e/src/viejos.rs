//! Rarezas de los PHY de 80003ES2LAN (GG82563) e ICH (IFE, IGP3) y los bits
//! que las erratas piden en el MAC.

use controlador::{Fallo, espera};
use intel_gbe::phy::Phy;
use intel_gbe::regs::{self as r, Regs};
use intel_gbe::semaforo::Cerrojo;

use crate::chip::Modelo;
use crate::{kmrn, pch};

/// El Kumeran del 80003 se reparte con el recurso `CSR` de `SW_FW_SYNC`.
const CSR: Cerrojo = Cerrojo::SwFw(0x8);

/// Registro paginado del GG82563: la página va en el registro 22, o en el 29
/// para los registros 30 y 31.
fn gg(regs: &Regs, phy: Phy, pagina: u16, registro: u8, quitar: u16, poner: u16) -> Result<(), Fallo> {
    let selector = if registro < 30 { 22 } else { 29 };
    phy.escribir(regs, selector, pagina)?;
    espera::pausa_us(200);
    let v = phy.leer(regs, registro)?;
    espera::pausa_us(200);
    phy.escribir(regs, registro, v & !quitar | poner)
}

pub fn preparar_gg82563(regs: &Regs, phy: Phy) -> Result<(), Fallo> {
    kmrn::escribir(regs, CSR, 0x4, 0xffff)?;
    kmrn::cambiar(regs, CSR, 0x9, 0, 0x3f)?;
    kmrn::cambiar(regs, CSR, 0x2, 0, 0x0010)?;
    // Portadora al enviar, reloj de envío de 25 MHz y cruce automático.
    gg(regs, phy, 2, 21, 0, 0x0010 | 0x0007)?;
    gg(regs, phy, 0, 16, 0x0002, 0x0060)?;
    // El reinicio del PHY aplica lo anterior.
    phy.cambiar(regs, 0, 0, 1 << 15)?;
    espera::pausa_ms(100);
    // FIFO del Kumeran sin paso intermedio e inactividad eléctrica.
    kmrn::escribir(regs, CSR, 0x0, 0x0008 | 0x0800)?;
    kmrn::cambiar(regs, CSR, 0x1f, 0, 0x2000)?;
    gg(regs, phy, 0, 26, 0x2000, 0)?;
    regs.cambiar(r::CTRL_EXT, r::CTRL_EXT_MODO_ENLACE, 0);
    // Sin firmware de gestión se permite la inactividad eléctrica.
    if regs.leer(r::FWSM) & (7 << 1) == 0 {
        gg(regs, phy, 193, 20, 0, 0x0001)?;
        gg(regs, phy, 193, 16, 0x0800, 0)?;
    }
    gg(regs, phy, 194, 18, 0, 0x0010)
}

/// El 80003 ajusta el hueco entre tramas y el Kumeran a la velocidad.
pub fn enlace_80003(regs: &Regs, phy: Phy, mbit: u32, completo: bool) -> Result<(), Fallo> {
    kmrn::escribir(regs, CSR, 0x10, if mbit == 1000 { 0x0000 } else { 0x0004 })?;
    regs.cambiar(r::TIPG, 0x3ff, if mbit == 1000 { 0x8 } else { 0x9 });
    gg(regs, phy, 193, 16, 0x0800, if mbit != 1000 && !completo { 0x0800 } else { 0 })
}

/// IFE (82562): cruce MDI/MDI-X automático.
pub fn preparar_ife(regs: &Regs, phy: Phy) -> Result<(), Fallo> {
    phy.cambiar(regs, 0x1c, 0x0040, 0x0080)
}

/// ICH8 con PHY IGP3: si el Kumeran perdió el sincronismo se reinicia el PHY;
/// si tras diez veces sigue igual, se renuncia a 1000 Mbit/s.
pub fn perdida_de_sincronismo(regs: &Regs, cerrojo: Cerrojo) -> Result<(), Fallo> {
    const DIAGNOSTICO: (u16, u8) = (770, 19);
    for _ in 0..10 {
        pch::paginado(regs, cerrojo, DIAGNOSTICO, 0, 0)?;
        if pch::paginado(regs, cerrojo, DIAGNOSTICO, 0, 0)? & 0x0002 == 0 {
            return Ok(());
        }
        regs.cambiar(r::CTRL, 0, 1 << 31);
        regs.asentar();
        espera::pausa_ms(10);
        regs.cambiar(r::CTRL, 1 << 31, 0);
        espera::pausa_ms(5);
    }
    // PHY_CTRL: sin gigabit ni en D0 ni fuera.
    regs.cambiar(0x0f10, 0, (1 << 6) | (1 << 3));
    Err(Fallo::protocolo("el Kumeran no recupera el sincronismo: se renuncia a 1000 Mbit/s"))
}

/// Bits de `TARC`, `CTRL_EXT`, `RFCTL` y demás que las erratas de cada chip
/// piden tras el reinicio.
pub fn erratas_del_mac(regs: &Regs, m: Modelo) {
    use Modelo::*;
    const TARC0: usize = 0x3840;
    const TARC1: usize = 0x3940;
    const IPV6_SIN_EXTENSIONES: u32 = (1 << 16) | (1 << 17);
    let mulr = regs.leer(r::TCTL) & (1 << 28) != 0;
    let tarc1_28 = if mulr { 0 } else { 1 << 28 };
    if m >= Ich8 {
        regs.cambiar(r::CTRL_EXT, 0, (1 << 22) | if m >= Pch { 1 << 20 } else { 0 });
        let ich8 = if m == Ich8 { (1 << 28) | (1 << 29) } else { 0 };
        regs.cambiar(TARC0, 0, ich8 | (1 << 23) | (1 << 24) | (1 << 26) | (1 << 27));
        regs.cambiar(TARC1, 1 << 28, tarc1_28 | (1 << 24) | (1 << 26) | (1 << 30));
        if m == Ich8 {
            regs.cambiar(r::STATUS, 1 << 31, 0);
        }
        regs.cambiar(r::RFCTL, 0, (1 << 6) | (1 << 7) | if m == Ich8 { IPV6_SIN_EXTENSIONES } else { 0 });
        if m >= Lpt {
            // PBECCSTS.ECC_ENABLE y CTRL.MEHE.
            regs.cambiar(0x100c, 0, 1 << 16);
            regs.cambiar(r::CTRL, 0, 1 << 19);
        }
        return;
    }
    match m {
        E82571 | E82572 => {
            regs.cambiar(TARC0, 0xf << 27, (1 << 23) | (1 << 24) | (1 << 25) | (1 << 26));
            regs.cambiar(TARC1, (1 << 28) | (1 << 29) | (1 << 30), tarc1_28 | (1 << 22) | (1 << 24) | (1 << 25) | (1 << 26));
            regs.cambiar(r::CTRL_EXT, 1 << 19, 0);
            if m == E82571 {
                // PBA_ECC: corrección del búfer de paquetes.
                regs.cambiar(0x1100, 0, 1);
            }
        }
        E80003 => {
            regs.cambiar(TARC0, (0xf << 27) | if regs.leer(r::STATUS) & r::STATUS_TBIMODE != 0 { 1 << 20 } else { 0 }, 0);
            regs.cambiar(TARC1, 1 << 28, tarc1_28);
        }
        _ => {
            regs.cambiar(TARC0, 0xf << 27, if m == E82573 { 0 } else { 1 << 26 });
            regs.cambiar(r::CTRL, 1 << 29, 0);
            regs.cambiar(r::CTRL_EXT, 1 << 23, 1 << 22);
        }
    }
    if matches!(m, E82571 | E82572 | E82573 | E80003) {
        regs.cambiar(r::RFCTL, 0, IPV6_SIN_EXTENSIONES);
    }
    if matches!(m, E82574 | E82583) {
        // GCR bit 22 y GCR2 bit 0.
        regs.cambiar(0x5b00, 0, 1 << 22);
        regs.cambiar(0x5b64, 0, 1);
    }
}
