//! Servicio de entrada (modo usuario).
//!
//! Lo arranca `inicio` después de `usb`, con estos canales en su mensaje
//! inicial (`papel::CANAL`): `administrador`, una conexión con el administrador
//! de aparatos; `entrada`, su primera conexión con un cliente; `usb`, una
//! conexión con el servicio `usb`, y `catalogo`, de donde salen los módulos.
//!
//! Todo el servicio es `entrada::servir`. No escribe en la consola salvo para
//! mostrar un fallo (D-035).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::sync::Arc;

use biblioteca as nv;
use controlador::catalogo;
use entrada::{NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR, servir};
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, eprintln};

nv::programa!(principal);

fn tomar(inicio: &mut Inicio, nombre: &str) -> Option<Canal> {
    match inicio.tomar_papel(papel::CANAL, Some(nombre)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => None,
    }
}

fn principal(mut inicio: Inicio) -> i64 {
    // Sin el recurso de energía corre igual y lo dice.
    nv::energia::iniciar_desde(&mut inicio);
    let (Some(aparatos), Some(canal)) = (tomar(&mut inicio, NOMBRE_CANAL_ADMINISTRADOR), tomar(&mut inicio, NOMBRE_CANAL)) else {
        eprintln!("entrada: el mensaje inicial no trae «{}» y «{}» (papel::CANAL)", NOMBRE_CANAL_ADMINISTRADOR, NOMBRE_CANAL);
        return -(Error::NoEncontrado as i64);
    };
    let usb = tomar(&mut inicio, usb::NOMBRE_CANAL);
    let catalogo = tomar(&mut inicio, catalogo::NOMBRE_CANAL).map(|c| Arc::new(catalogo::Cliente::nuevo(c)));
    servir(canal, aparatos, usb, catalogo)
}
