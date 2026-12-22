//! Programa del servicio `respaldo`: lee su mensaje inicial y corre `respaldo::servir`.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, eprintln};
use respaldo::{NOMBRE_CANAL, servir};

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    nv::energia::iniciar_desde(&mut inicio);
    match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => servir(Canal::desde_manija(m.manija)),
        _ => {
            eprintln!("respaldo: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL);
            -(Error::NoEncontrado as i64)
        }
    }
}
