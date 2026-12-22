//! Programa del servicio `hora`: lee su mensaje inicial y corre `hora::servir`.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use hora::{Entradas, NOMBRE_CANAL, NOMBRE_RED, NOMBRE_RELOJ, servir};
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, Recurso, eprintln};

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    nv::energia::iniciar_desde(&mut inicio);
    let canal = |inicio: &mut Inicio, nombre| match inicio.tomar_papel(papel::CANAL, Some(nombre)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => None,
    };
    let Some(control) = canal(&mut inicio, NOMBRE_CANAL) else {
        eprintln!("hora: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL);
        return -(Error::NoEncontrado as i64);
    };
    let red = canal(&mut inicio, NOMBRE_RED);
    let reloj = match inicio.tomar_papel(papel::RECURSO, Some(NOMBRE_RELOJ)) {
        Some(m) if m.tipo == Some(TipoObjeto::Recurso) => Some(Recurso::desde_manija(m.manija)),
        _ => None,
    };
    servir(Entradas { control, red, reloj })
}
