//! El servicio de los buses como programa propio: lee su mensaje inicial y llama a
//! `buses::servir`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::catalogo;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, Recurso, eprintln};

use buses::{NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR, RECURSOS, servir};

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    nv::energia::iniciar_desde(&mut inicio);
    let mut canal = |nombre: &str| match inicio.tomar_papel(papel::CANAL, Some(nombre)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => {
            eprintln!("buses: el mensaje inicial no trae el canal «{}» (papel::CANAL): el servicio no arranca", nombre);
            None
        }
    };
    let (Some(propio), Some(administrador), Some(catalogo)) =
        (canal(NOMBRE_CANAL), canal(NOMBRE_CANAL_ADMINISTRADOR), canal(catalogo::NOMBRE_CANAL))
    else {
        return -(Error::NoEncontrado as i64);
    };
    let mut recursos = Vec::new();
    for (_, nombre) in RECURSOS {
        match inicio.tomar_papel(papel::RECURSO, Some(nombre)) {
            Some(m) if m.tipo == Some(TipoObjeto::Recurso) => recursos.push((m.nombre, Recurso::desde_manija(m.manija))),
            _ => eprintln!("buses: el mensaje inicial no trae el recurso «{}»: sin los SMBus que lo necesitan", nombre),
        }
    }
    servir(propio, administrador, Arc::new(catalogo::Cliente::nuevo(catalogo)), recursos, None)
}
