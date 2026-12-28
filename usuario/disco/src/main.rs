//! Servicio de discos (modo usuario).
//!
//! Lo arranca `inicio` con `biblioteca::lanzar`, con tres manijas de canal en su
//! mensaje inicial (`papel::CANAL`): `disco`, su primera conexión (la que puede
//! escribir); `administrador`, una conexión con el administrador de aparatos, y
//! `catalogo`, de donde salen los módulos que manejan cada controlador. Y un
//! los recursos de `disco::RECURSOS` (`papel::RECURSO`).
//!
//! # Lo que decide este servicio
//! - Maneja todo aparato al que el catálogo le da un módulo de la familia
//!   `almacenamiento`; no sabe nada de ninguno en particular.
//! - No escribe nunca por su cuenta: solo cuando una conexión que puede
//!   escribir lo pide. Una conexión de solo lectura no escribe ni vacía.
//! - Cuando algo falla, lo escribe completo en la consola (D-035) y también lo
//!   deja en el registro del disco (`ERRORES`). Fuera de eso no escribe.
//!
//! Todo el servicio es `disco::servir` (la biblioteca del crate); este
//! programa solo lee su mensaje inicial y lo llama. Si un grupo de aislamiento
//! lo comparte con otro manejador, lo corre el `anfitrion` en su lugar. Los
//! controladores están en sus módulos; el protocolo, en la biblioteca del crate.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use controlador::catalogo::Cliente as Catalogo;
use disco::{NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR, NOMBRE_CANAL_CATALOGO, RECURSOS, servir};
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, Recurso, eprintln};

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
    // La suscripción a los eventos de energía (si el mensaje trae el recurso):
    // el servicio vuelve a tomar los controladores al reanudar.
    nv::energia::iniciar_desde(&mut inicio);
    let Some(canal) = canal_inicial(&mut inicio, NOMBRE_CANAL) else {
        return -(Error::NoEncontrado as i64);
    };
    let Some(administrador) = canal_inicial(&mut inicio, NOMBRE_CANAL_ADMINISTRADOR) else {
        return -(Error::NoEncontrado as i64);
    };
    let catalogo = canal_inicial(&mut inicio, NOMBRE_CANAL_CATALOGO).map(|c| Arc::new(Catalogo::nuevo(c)));
    let mut recursos = Vec::new();
    for (_, nombre) in RECURSOS {
        match inicio.tomar_papel(papel::RECURSO, Some(nombre)) {
            Some(m) if m.tipo == Some(TipoObjeto::Recurso) => recursos.push((String::from(nombre), Recurso::desde_manija(m.manija))),
            _ => eprintln!("disco: el mensaje inicial no trae el recurso «{}», para los IDE en modo compatible", nombre),
        }
    }
    servir(canal, administrador, catalogo, recursos)
}
