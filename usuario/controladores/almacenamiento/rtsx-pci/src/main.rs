//! `ctl-almacenamiento-rtsx-pci`: los lectores de tarjetas Realtek conectados
//! por PCIe. El protocolo de las tarjetas lo pone `sdmmc`; aquí va el lector.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod modelos;
mod ranura;
mod registros;
mod reloj;

use alloc::boxed::Box;
use alloc::format;
use alloc::sync::Arc;

use controlador::familias::almacenamiento::{Almacenamiento, Aviso, ControladorAlmacenamiento};
use controlador::modulo::AparatoModulo;
use controlador::pci::{Dma, Registros, Vectores};
use controlador::{Causa, Contexto, Fallo, Regla};
use sdmmc::{Anfitrion, Tarjetas};

use chip::{BYTES_DE_BUFER, Puente};
use modelos::Modelo;
use ranura::Ranura;

/// Lo que ocupan los registros del procesador del lector.
const VENTANA: usize = 0x20;

// Se listan los identificadores uno a uno: el 10ec:8168 y vecinos son
// tarjetas de red.
controlador::modulo! {
    nombre: "ctl-almacenamiento-rtsx-pci",
    familia: Almacenamiento,
    reglas: &[
        Regla::pci(0x10ec, 0x5209), Regla::pci(0x10ec, 0x5229), Regla::pci(0x10ec, 0x5286),
        Regla::pci(0x10ec, 0x5287), Regla::pci(0x10ec, 0x5289), Regla::pci(0x10ec, 0x5227),
        Regla::pci(0x10ec, 0x522a), Regla::pci(0x10ec, 0x5249), Regla::pci(0x10ec, 0x524a),
        Regla::pci(0x10ec, 0x525a), Regla::pci(0x10ec, 0x5260), Regla::pci(0x10ec, 0x5261),
        Regla::pci(0x10ec, 0x5228), Regla::pci(0x10ec, 0x5264),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { nombre, aparato, identidad, avisos, diario, .. } = contexto;
    let AparatoModulo::Pci(aparato) = aparato else {
        return Err(Fallo::nuevo(Causa::Argumento, "este lector solo existe en PCIe"));
    };
    let id = identidad.valores[1] as u16;
    let Some(modelo) = Modelo::de(id) else {
        return Err(Fallo::no_soportado(&format!("el lector 10ec:{:04x}", id)));
    };
    let registros = Registros::bar(&aparato, modelo.bar(), VENTANA)?;
    aparato.bus_maestro(true).map_err(|e| Fallo::sistema("habilitar el bus maestro", e))?;
    let dma = Dma::nuevo(&aparato, 32)?;
    let bufer = dma.coherente(BYTES_DE_BUFER)?;
    let vectores = Arc::new(Vectores::pedir(&aparato, &avisos, 0, 1, 1)?);
    let aviso = Aviso::from(vectores.modo());

    let mut puente = Puente::nuevo(registros, Arc::new(aparato), modelo, bufer)?;
    puente.leer_version();
    puente.leer_ajustes_del_equipo();
    puente.arrancar();
    puente.comprobar("al arrancar el lector")?;

    let nombre_ranura = format!("{} (10ec:{:04x})", modelo.nombre(), id);
    let ranura: Box<dyn Anfitrion> = Box::new(Ranura::nueva(puente, nombre_ranura, vectores, dma)?);
    Ok(Box::new(Tarjetas::nuevo(nombre, alloc::vec![ranura], aviso, diario)?))
}
