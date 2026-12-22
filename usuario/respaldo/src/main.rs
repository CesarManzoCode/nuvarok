//! Programa del servicio `respaldo`: lee su mensaje inicial y corre `respaldo::servir`.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, Recurso, eprintln};
use respaldo::{NOMBRE_CANAL, RECURSO_MEDICIONES, RECURSO_RESPALDO, Recursos, servir, testigo};

nv::programa!(principal);

fn recurso(inicio: &mut Inicio, nombre: &str) -> Option<Recurso> {
    inicio
        .tomar_papel(papel::RECURSO, Some(nombre))
        .filter(|m| m.tipo == Some(TipoObjeto::Recurso))
        .map(|m| Recurso::desde_manija(m.manija))
}

fn principal(mut inicio: Inicio) -> i64 {
    if let Some(m) = inicio.tomar_papel(papel::CANAL, Some(testigo::NOMBRE_CANAL)) {
        return testigo::servir(Canal::desde_manija(m.manija));
    }
    nv::energia::iniciar_desde(&mut inicio);
    let Some(respaldo) = recurso(&mut inicio, RECURSO_RESPALDO) else {
        eprintln!("respaldo: el mensaje inicial no trae el recurso «{}»", RECURSO_RESPALDO);
        return -(Error::NoEncontrado as i64);
    };
    let recursos = Recursos { respaldo, mediciones: recurso(&mut inicio, RECURSO_MEDICIONES) };
    match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => servir(Canal::desde_manija(m.manija), recursos),
        _ => {
            eprintln!("respaldo: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL);
            -(Error::NoEncontrado as i64)
        }
    }
}
