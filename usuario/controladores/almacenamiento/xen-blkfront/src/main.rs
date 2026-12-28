//! El disco paravirtual de Xen (blkfront): un anillo compartido con el dorso y
//! páginas concedidas para los datos. Los datos del protocolo, en I-084.
//! Declaración: `docs/declaraciones/ctl-almacenamiento-xen-blkfront.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod disco;

use alloc::boxed::Box;

use biblioteca as nv;
use controlador::familias::almacenamiento::{Almacenamiento, ControladorAlmacenamiento};
use controlador::modulo::AparatoModulo;
use controlador::{Causa, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-almacenamiento-xen-blkfront",
    familia: Almacenamiento,
    reglas: &[Regla::otro("xen", "vbd")],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorAlmacenamiento>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let canal = match aparato {
        AparatoModulo::Otro { conexion, .. } => *conexion
            .downcast::<nv::Canal>()
            .map_err(|_| Fallo::nuevo(Causa::Argumento, "la conexión de Xen no es un canal"))?,
        _ => return Err(Fallo::no_soportado("este controlador solo maneja los discos de Xen")),
    };
    let aparato = Box::new(controlador::remoto::xen::Cliente::nuevo(canal)?);
    Ok(Box::new(disco::Disco::abrir(aparato, avisos, diario)?))
}
