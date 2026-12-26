//! `bluetooth.elf`, el servicio de Bluetooth.
//!
//! Lo arranca `inicio` con su canal (`bluetooth`, su primer cliente), una
//! conexión con el administrador de aparatos (`administrador`) y otra con el
//! catálogo de controladores (`catalogo`), más el recurso de energía. Sin
//! adaptador sigue corriendo: toma el primero que aparezca.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::sync::Arc;

use biblioteca as nv;
use controlador::catalogo;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, eprintln};

use bluetooth::protocolo::{NOMBRE_ADMINISTRADOR, NOMBRE_CANAL};

mod adaptador;
mod almacen;
mod servicio;

nv::programa!(principal);

fn canal(inicio: &mut Inicio, nombre: &str) -> Option<Canal> {
    match inicio.tomar_papel(papel::CANAL, Some(nombre)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => None,
    }
}

fn principal(mut inicio: Inicio) -> i64 {
    nv::energia::iniciar_desde(&mut inicio);
    let Some(primero) = canal(&mut inicio, NOMBRE_CANAL) else {
        eprintln!("bluetooth: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL);
        return -(Error::NoEncontrado as i64);
    };
    let administrador = canal(&mut inicio, NOMBRE_ADMINISTRADOR);
    let catalogo = canal(&mut inicio, catalogo::NOMBRE_CANAL).map(|c| Arc::new(catalogo::Cliente::nuevo(c)));
    if administrador.is_none() || catalogo.is_none() {
        eprintln!("bluetooth: sin administrador de aparatos o sin catálogo de controladores no habrá adaptador");
    }
    servicio::servir(primero, administrador, catalogo)
}
