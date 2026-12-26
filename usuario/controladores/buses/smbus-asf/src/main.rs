//! AMD ASF (`AMDI001A`): su maestro solo escribe, y lo hace por el puerto 0
//! del SMBus del FCH, donde están las memorias SPD y los reguladores de la
//! placa. No se maneja; se dice por qué.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;

use controlador::familias::buses::{Buses, ControladorBuses};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-buses-smbus-asf",
    familia: Buses,
    reglas: &[Regla::acpi("AMDI001A")],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(_contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    Err(Fallo::no_soportado(
        "AMD ASF solo escribe, y por el puerto del SMBus donde están las SPD y los reguladores: ahí no se escribe",
    ))
}
