//! Programa del servicio `video`: lee su mensaje inicial y corre `video::servir`.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, eprintln};
use video::{Entregas, NOMBRE_CANAL, NOMBRE_CANAL_APARATOS, servir};

nv::programa!(principal);

fn canal(inicio: &mut Inicio, nombre: &str) -> Option<Canal> {
    match inicio.tomar_papel(papel::CANAL, Some(nombre)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => {
            eprintln!("video: el mensaje inicial no trae el canal «{}» (papel::CANAL)", nombre);
            None
        }
    }
}

fn principal(mut inicio: Inicio) -> i64 {
    nv::energia::iniciar_desde(&mut inicio);
    let servicio = canal(&mut inicio, NOMBRE_CANAL);
    let aparatos = canal(&mut inicio, NOMBRE_CANAL_APARATOS);
    let entregas = Entregas::tomar(&mut inicio);
    match (servicio, aparatos) {
        (Some(s), Some(a)) => servir(s, a, entregas),
        _ => -(Error::NoEncontrado as i64),
    }
}
