//! Servicio de discos AHCI (modo usuario).
//!
//! Lo arranca `inicio` con `biblioteca::lanzar`, con dos manijas de canal en
//! su mensaje inicial (`papel::CANAL`): `disco`, su primera conexión (la que
//! puede escribir), y `administrador`, una conexión con el administrador de
//! aparatos, de donde toma los controladores SATA.
//!
//! # Lo que decide este servicio
//! - Solo maneja controladores AHCI (clase 0x01, subclase 0x06, interfaz
//!   0x01) y solo discos ATA; un lector óptico u otro aparato se lista y no se
//!   toca.
//! - No escribe nunca por su cuenta: solo cuando una conexión que puede
//!   escribir lo pide. Una conexión de solo lectura no escribe ni vacía.
//! - Cuando algo falla, lo escribe completo en la consola (D-035) y también lo
//!   deja en el registro del disco (`ERRORES`). Fuera de eso no escribe.
//!
//! Los controladores y la memoria de DMA se explican en `ahci.rs`; el
//! protocolo, en la biblioteca del crate.

#![no_std]
#![no_main]

extern crate alloc;

mod ahci;
mod servicio;

use biblioteca as nv;
use disco::{NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR};
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, eprintln};

use servicio::Servicio;

nv::programa!(principal);

fn canal_inicial(inicio: &mut Inicio, nombre: &str) -> Option<Canal> {
    match inicio.tomar_papel(papel::CANAL, Some(nombre)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => {
            eprintln!("disco: el mensaje inicial no trae el canal «{}» (papel::CANAL)", nombre);
            None
        }
    }
}

fn principal(mut inicio: Inicio) -> i64 {
    let Some(canal) = canal_inicial(&mut inicio, NOMBRE_CANAL) else {
        return -(Error::NoEncontrado as i64);
    };
    let Some(administrador) = canal_inicial(&mut inicio, NOMBRE_CANAL_ADMINISTRADOR) else {
        return -(Error::NoEncontrado as i64);
    };
    match Servicio::iniciar(canal, administrador) {
        Ok(mut servicio) => servicio.atender(),
        Err((que, e)) => {
            eprintln!("disco: {}: {} ({:?})", que, e.nombre(), e);
            -(e as i64)
        }
    }
}
