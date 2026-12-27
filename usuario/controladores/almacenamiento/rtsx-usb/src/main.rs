//! `ctl-almacenamiento-rtsx-usb`: los lectores de tarjetas Realtek por USB
//! (RTS5129, RTS5139 y RTS5179). El protocolo de las tarjetas lo pone `sdmmc`.

#![no_std]
#![no_main]

extern crate alloc;

mod lector;
mod ranura;
mod registros;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::almacenamiento::{Almacenamiento, Aviso, ControladorAlmacenamiento};
use controlador::modulo::AparatoModulo;
use controlador::{Causa, Contexto, Fallo, Regla};
use sdmmc::{Anfitrion, Tarjetas};

use lector::Lector;
use ranura::Ranura;

controlador::modulo! {
    nombre: "ctl-almacenamiento-rtsx-usb",
    familia: Almacenamiento,
    reglas: &[Regla::usb(0x0bda, 0x0129), Regla::usb(0x0bda, 0x0139), Regla::usb(0x0bda, 0x0140)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { nombre, aparato, avisos, diario, .. } = contexto;
    let AparatoModulo::Usb(usb) = aparato else {
        return Err(Fallo::nuevo(Causa::Argumento, "este lector solo existe en USB"));
    };
    usb.avisar_retiro(&avisos, 0)?;
    let mut lector = Lector::nuevo(usb)?;
    lector.arrancar()?;
    let nombre_ranura = format!("Realtek USB {:04x}", lector.usb.producto());
    let ranura: Box<dyn Anfitrion> = Box::new(Ranura::nueva(lector, nombre_ranura));
    // No hay interrupción de tarjeta: se mira cada rato.
    Ok(Box::new(Tarjetas::nuevo(nombre, alloc::vec![ranura], Aviso::Sondeo, diario)?))
}
