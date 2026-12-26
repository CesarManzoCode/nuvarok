//! `ctl-almacenamiento-alcor`: los lectores de tarjetas Alcor Micro AU6601,
//! AU6621 y AU6625. El protocolo de las tarjetas lo pone `sdmmc`.

#![no_std]
#![no_main]

extern crate alloc;

mod ranura;
mod registros;

use alloc::boxed::Box;
use alloc::sync::Arc;

use controlador::familias::almacenamiento::{Almacenamiento, Aviso, ControladorAlmacenamiento};
use controlador::modulo::AparatoModulo;
use controlador::pci::{Dma, Registros, Vectores};
use controlador::{Causa, Contexto, Fallo, Regla};
use sdmmc::{Anfitrion, Tarjetas};

use ranura::{BYTES_DE_REBOTE, Ranura};

controlador::modulo! {
    nombre: "ctl-almacenamiento-alcor",
    familia: Almacenamiento,
    reglas: &[Regla::pci(0x1aea, 0x6601), Regla::pci(0x1aea, 0x6621), Regla::pci(0x1aea, 0x6625)],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { nombre, aparato, identidad, avisos, diario, .. } = contexto;
    let AparatoModulo::Pci(aparato) = aparato else {
        return Err(Fallo::nuevo(Causa::Argumento, "este lector solo existe en PCIe"));
    };
    let id = identidad.valores[1] as u16;
    let registros = Registros::bar(&aparato, 0, registros::VENTANA)?;
    aparato.bus_maestro(true).map_err(|e| Fallo::sistema("habilitar el bus maestro", e))?;
    let rebote = Dma::nuevo(&aparato, 32)?.coherente(BYTES_DE_REBOTE)?;
    let vectores = Arc::new(Vectores::pedir(&aparato, &avisos, 0, 1, 1)?);
    let aviso = Aviso::from(vectores.modo());

    let ranura: Box<dyn Anfitrion> = Box::new(Ranura::nueva(registros, Arc::new(aparato), id, vectores, rebote)?);
    Ok(Box::new(Tarjetas::nuevo(nombre, alloc::vec![ranura], aviso, diario)?))
}
