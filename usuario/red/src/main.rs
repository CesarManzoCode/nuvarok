//! Servicio de red (modo usuario).
//!
//! Lo arranca `inicio` con `biblioteca::lanzar`, con dos canales en su
//! mensaje inicial (`papel::CANAL`): el del servicio, de nombre `red` (su
//! primer cliente), y una conexión con el administrador de aparatos, de
//! nombre `administrador`, por donde pide el Ethernet. Sin la segunda sigue
//! sin Ethernet integrada (solo interfaces externas). Sin la primera termina
//! con `-(NoEncontrado)`.
//!
//! Todo el servicio es `red::servir` (la biblioteca del crate); este programa
//! solo lee su mensaje inicial y lo llama. Si un grupo de aislamiento lo
//! comparte con otro manejador, lo corre el `anfitrion` en su lugar.
//!
//! No escribe en la consola salvo para mostrar un fallo; lo que sabe de cada
//! interfaz lo dice `Cliente::detalle`.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, eprintln};

use red::protocolo::{NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR};
use red::servir;

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    // La suscripción a los eventos de energía (si el mensaje trae el recurso): el
    // servicio vuelve a tomar la Ethernet al reanudar.
    nv::energia::iniciar_desde(&mut inicio);
    let canal = match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Canal::desde_manija(m.manija),
        _ => {
            eprintln!("red: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL);
            return -(Error::NoEncontrado as i64);
        }
    };
    let administrador = match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL_ADMINISTRADOR)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => {
            eprintln!(
                "red: el mensaje inicial no trae la conexión con el administrador de aparatos «{}» (papel::CANAL): sin Ethernet integrada",
                NOMBRE_CANAL_ADMINISTRADOR
            );
            None
        }
    };
    servir(canal, administrador)
}
