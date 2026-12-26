//! Richtek RT1711H y RT1715, y el Etek ET7304: TCPCI con registros propios
//! para la señal de CC, el filtro y el ahorro en reposo.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;

use controlador::familias::usbc::{ControladorUsbc, Usbc};
use controlador::{Contexto, Fallo, Regla, espera};
use tcpc::Puerto;
use tcpc::tcpci::{Propio, Registros, Tcpci};

controlador::modulo! {
    nombre: "ctl-usbc-rt1711h",
    familia: Usbc,
    reglas: &[
        Regla::acpi("richtek,rt1711h"),
        Regla::acpi("richtek,rt1715").dato(1),
        Regla::acpi("etekmicro,et7304").dato(1),
        Regla::otro("i2c", "rt1711h"),
        Regla::otro("i2c", "rt1715").dato(1),
        Regla::otro("i2c", "et7304").dato(1),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const PHYCTRL1: u8 = 0x80;
const PHYCTRL2: u8 = 0x81;
const RTCTRL8: u8 = 0x9b;
const RTCTRL11: u8 = 0x9e;
const RTCTRL13: u8 = 0xa0;
const RTCTRL14: u8 = 0xa1;
const RTCTRL15: u8 = 0xa2;
const RTCTRL16: u8 = 0xa3;
/// Reposo automático; se apaga mientras se da VCONN.
const REPOSO: u8 = 1 << 3;
/// Mensajes extendidos de PD 3 (RT1715).
const EXTENDIDOS: u8 = 1 << 4;

struct Richtek {
    rt1715: bool,
}

impl Propio for Richtek {
    fn nombre(&self) -> &'static str {
        if self.rt1715 { "RT1715" } else { "RT1711H" }
    }

    fn preparar(&mut self, regs: &Registros) -> Result<(), Fallo> {
        // Reinicio por programa, que borra lo de una vida anterior.
        regs.escribir8(RTCTRL13, 1)?;
        espera::pausa_ms(2);
        // Reloj de 300 kHz, sin modo de barco, reposo automático, 32 ms.
        regs.escribir8(RTCTRL8, 1 << 5 | REPOSO | 2 | if self.rt1715 { EXTENDIDOS } else { 0 })?;
        // El chip suelta el I²C si queda a medias 200 ms.
        regs.escribir8(RTCTRL11, 1 << 7 | 0x0f)?;
        // Filtro de CC, periodo y reparto de la alternancia.
        regs.escribir8(RTCTRL14, 0x0f)?;
        regs.escribir8(RTCTRL15, 0x04)?;
        regs.escribir16(RTCTRL16, 330)?;
        // Reintento de descartados y ancho del bit BMC.
        regs.escribir8(PHYCTRL1, 0xf1)?;
        regs.escribir8(PHYCTRL2, 62)
    }

    fn vconn(&mut self, regs: &Registros, encendido: bool) -> Result<(), Fallo> {
        regs.cambiar8(RTCTRL8, REPOSO, if encendido { 0 } else { REPOSO })
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorUsbc>, Fallo> {
    let Contexto { aparato, avisos, diario, dato, .. } = contexto;
    let chip = Tcpci::identificar(aparato.i2c()?, Richtek { rt1715: dato == 1 })?;
    Ok(Box::new(Puerto::iniciar(chip, &avisos, diario)?))
}
