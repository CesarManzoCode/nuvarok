//! El servicio de impresión como programa propio: toma los canales de su mensaje
//! inicial y llama a `impresion::servir`. Sin administrador o sin catálogo no hay
//! impresoras USB; sin red no hay impresoras ni escáneres de red. Lo que falte se
//! dice y se sigue con el resto.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::sync::Arc;

use biblioteca as nv;
use controlador::catalogo;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, eprintln};

use impresion::{NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR, servir};

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    nv::energia::iniciar_desde(&mut inicio);
    let mut canal = |nombre: &str| match inicio.tomar_papel(papel::CANAL, Some(nombre)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => {
            eprintln!("impresion: el mensaje inicial no trae el canal «{}»", nombre);
            None
        }
    };
    let Some(propio) = canal(NOMBRE_CANAL) else {
        return -(Error::NoEncontrado as i64);
    };
    let administrador = canal(NOMBRE_CANAL_ADMINISTRADOR);
    let catalogo = canal(catalogo::NOMBRE_CANAL).map(|c| Arc::new(catalogo::Cliente::nuevo(c)));
    let red = canal(red::NOMBRE_CANAL);
    servir(propio, administrador, catalogo, red)
}
