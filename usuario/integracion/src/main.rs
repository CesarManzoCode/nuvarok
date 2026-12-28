//! El servicio de integración como programa propio: toma los canales de su
//! mensaje inicial y llama a `integracion::servir`. Solo se lanza cuando hay un
//! anfitrión (o un aparato de carpetas) que lo ofrece.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::sync::Arc;

use biblioteca as nv;
use controlador::catalogo;
use integracion::{NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR, servir};
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, eprintln};

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    nv::energia::iniciar_desde(&mut inicio);
    let mut canal = |nombre: &str| match inicio.tomar_papel(papel::CANAL, Some(nombre)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => {
            eprintln!("integracion: el mensaje inicial no trae el canal «{}»", nombre);
            None
        }
    };
    let Some(propio) = canal(NOMBRE_CANAL) else {
        return -(Error::NoEncontrado as i64);
    };
    let administrador = canal(NOMBRE_CANAL_ADMINISTRADOR);
    let catalogo = canal(catalogo::NOMBRE_CANAL).map(|c| Arc::new(catalogo::Cliente::nuevo(c)));
    servir(propio, administrador, catalogo)
}
