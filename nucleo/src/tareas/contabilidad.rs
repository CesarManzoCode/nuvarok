//! Contabilidad de tiempo con el TSC en cada transición (I-010, sección 11).
//!
//! Cada CPU sabe en qué modo está (núcleo, usuario, huésped o inactiva) y el
//! TSC de la última transición. En cada cambio de modo (entrada al núcleo
//! desde usuario, vuelta a usuario, cambio de hilo, entrada y salida del
//! reposo) se cobra lo transcurrido al hilo en curso (en ciclos del TSC, que
//! se convierten a ns al leerlos) y a la CPU (en ns, con
//! `medicion::contabilizar`, que es donde viven los tiempos por CPU). Es
//! exacto y no depende de ningún tic: cuesta una lectura del TSC por
//! transición.

use super::cola::{ColaCpu, Local};
use super::hilo::Hilo;
use crate::medicion;

/// Modo en que está la CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Modo {
    Nucleo,
    Usuario,
    Huesped,
    Inactiva,
}

/// Cobra lo transcurrido desde la última transición al modo vigente y pasa
/// a `nuevo`. `hilo` es el hilo que estuvo corriendo (ninguno en inactiva).
pub(super) fn transicion(cc: &ColaCpu, local: &mut Local, hilo: Option<&Hilo>, nuevo: Modo, ahora_tsc: u64) {
    let delta = ahora_tsc.wrapping_sub(local.marca);
    if local.marca != 0 && (delta as i64) > 0 {
        let ns = crate::reloj::tsc_a_ns(delta);
        let modo = match local.modo {
            Modo::Usuario => {
                if let Some(h) = hilo {
                    h.cobrar_usuario(delta);
                }
                medicion::Modo::Usuario
            }
            Modo::Huesped => {
                if let Some(h) = hilo {
                    h.cobrar_huesped(delta);
                }
                medicion::Modo::Huesped
            }
            Modo::Nucleo => {
                if let Some(h) = hilo {
                    h.cobrar_nucleo(delta);
                }
                medicion::Modo::Nucleo
            }
            Modo::Inactiva => medicion::Modo::Inactivo,
        };
        medicion::contabilizar(cc.indice, modo, ns);
    }
    local.marca = ahora_tsc;
    local.modo = nuevo;
}
