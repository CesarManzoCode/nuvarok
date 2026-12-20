//! Servicio USB (modo usuario).
//!
//! Lo arranca `inicio` con `biblioteca::lanzar`, con tres canales en su mensaje
//! inicial (`papel::CANAL`): `administrador` (una conexión con el
//! administrador de aparatos, de donde sale cada controlador xHCI), `usb`
//! (el canal del servicio) y, opcional, `red` (una conexión con el servicio
//! `red`, donde se registran las interfaces RNDIS del celular). Todo el
//! servicio es `usb::servir` (la biblioteca del crate); este programa solo lee
//! su mensaje inicial y lo llama. Si un grupo de aislamiento lo comparte con
//! otro manejador, lo corre el `anfitrion` en su lugar.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, eprintln};
use usb::{NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR, NOMBRE_CANAL_RED, servir};

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    // La suscripción a los eventos de energía (si el mensaje trae el recurso):
    // el servicio vuelve a tomar los controladores xHCI al reanudar.
    nv::energia::iniciar_desde(&mut inicio);
    let administrador = match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL_ADMINISTRADOR)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Canal::desde_manija(m.manija),
        _ => {
            eprintln!("usb: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL_ADMINISTRADOR);
            return -(Error::NoEncontrado as i64);
        }
    };
    let canal = match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Canal::desde_manija(m.manija),
        _ => {
            eprintln!("usb: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL);
            return -(Error::NoEncontrado as i64);
        }
    };
    // El canal con `red` es opcional.
    let red = match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL_RED)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => None,
    };
    servir(canal, administrador, red)
}
