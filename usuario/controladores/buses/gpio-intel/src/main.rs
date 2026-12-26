//! GPIO y control de pines de Intel: los chipsets con comunidades de `pad`
//! (`pch`), Bay Trail (`byt`), Cherry Trail (`chv`) y Lynx/Wildcat Point (`lpt`).

#![no_std]
#![no_main]

extern crate alloc;

mod byt;
mod chv;
mod lpt;
mod pch;
mod plataforma;
mod tablas;

use alloc::boxed::Box;
use alloc::format;
use alloc::sync::Arc;

use comun_buses::Estado;
use comun_buses::gpio::ModuloGpio;
use controlador::buses::acpi::AparatoAcpi;
use controlador::familias::buses::{Buses, ControladorBuses};
use controlador::{Avisos, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-buses-gpio-intel",
    familia: Buses,
    reglas: &[
        Regla::acpi("INT33FC"), Regla::acpi("INT33B2"), Regla::acpi("INT33FF"), Regla::acpi("INT33C7"),
        Regla::acpi("INT3437"), Regla::acpi("INT344B"), Regla::acpi("INT3451"), Regla::acpi("INT345D"),
        Regla::acpi("INT3452"), Regla::acpi("INT34D1"), Regla::acpi("INT3453"), Regla::acpi("INT3450"),
        Regla::acpi("INT34BB"), Regla::acpi("INT3455"), Regla::acpi("INT34C3"), Regla::acpi("INT34C8"),
        Regla::acpi("INT34C5"), Regla::acpi("INT34C6"), Regla::acpi("INTC1055"), Regla::acpi("INTC1056"),
        Regla::acpi("INTC1057"), Regla::acpi("INTC1085"), Regla::acpi("INTC105E"), Regla::acpi("INTC1083"),
        Regla::acpi("INTC1082"), Regla::acpi("INTC1084"), Regla::acpi("INTC1020"), Regla::acpi("INT34C4"),
        Regla::acpi("INT3536"), Regla::acpi("INTC1071"), Regla::acpi("INTC3001"), Regla::acpi("INTC3000"),
        Regla::acpi("INTC105F"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn armar<P: comun_buses::gpio::Pines>(
    nombre: alloc::string::String,
    pines: P,
    acpi: Box<dyn AparatoAcpi>,
    avisos: &Avisos,
    estado: Arc<Estado>,
) -> Result<Box<dyn ControladorBuses>, Fallo> {
    Ok(Box::new(ModuloGpio::nuevo(nombre, pines, acpi, avisos, estado)?))
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, avisos, nombre, .. } = contexto;
    let acpi = aparato.acpi()?;
    let estado = Arc::new(Estado::default());
    let hid = acpi.hid();
    estado.anotar(format!("{} ({}, _UID «{}»)", acpi.ruta(), hid, acpi.uid()));
    match hid.as_str() {
        "INT33FC" | "INT33B2" => {
            let pines = byt::BayTrail::iniciar(&*acpi)?;
            armar(nombre, pines, acpi, &avisos, estado)
        }
        "INT33FF" => {
            let pines = chv::CherryTrail::iniciar(&*acpi)?;
            armar(nombre, pines, acpi, &avisos, estado)
        }
        "INT33C7" | "INT3437" => {
            let pines = lpt::LynxPoint::iniciar(&*acpi)?;
            armar(nombre, pines, acpi, &avisos, estado)
        }
        "INTC105F" => {
            let pines = plataforma::iniciar(&*acpi, &estado)?;
            armar(nombre, pines, acpi, &avisos, estado)
        }
        _ => {
            let pines = pch::Pch::iniciar(&*acpi, &estado)?;
            armar(nombre, pines, acpi, &avisos, estado)
        }
    }
}
