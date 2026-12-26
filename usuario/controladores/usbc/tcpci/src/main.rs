//! Controladores de puerto que siguen TCPCI (NXP PTN5110 y compatibles).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;

use controlador::familias::usbc::{ControladorUsbc, Usbc};
use controlador::{Contexto, Fallo, Regla};
use tcpc::Puerto;
use tcpc::tcpci::{Generico, Tcpci};

controlador::modulo! {
    nombre: "ctl-usbc-tcpci",
    familia: Usbc,
    reglas: &[Regla::acpi("nxp,ptn5110"), Regla::acpi("tcpci"), Regla::otro("i2c", "tcpci")],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorUsbc>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let chip = Tcpci::identificar(aparato.i2c()?, Generico)?;
    Ok(Box::new(Puerto::iniciar(chip, &avisos, diario)?))
}
