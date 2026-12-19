//! Contabilidad de tiempo con el TSC en cada transición (I-010, sección 11).
//!
//! Cada CPU sabe en qué modo está (núcleo, usuario, huésped o inactiva) y el
//! TSC de la última transición. En cada cambio de modo (entrada al núcleo
//! desde usuario, vuelta a usuario, cambio de hilo) se cobra lo transcurrido
//! al hilo en curso y a la CPU. Es exacto y no depende de ningún tic: cuesta
//! una lectura del TSC por transición. Los tiempos se guardan en ciclos y se
//! convierten a ns al leerlos.

use core::sync::atomic::Ordering;

use super::cola::{ColaCpu, Local};
use super::hilo::Hilo;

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
        match local.modo {
            Modo::Usuario => {
                cc.tiempo_usuario.fetch_add(delta, Ordering::Relaxed);
                if let Some(h) = hilo {
                    h.cobrar_usuario(delta);
                }
            }
            Modo::Huesped => {
                cc.tiempo_huesped.fetch_add(delta, Ordering::Relaxed);
                if let Some(h) = hilo {
                    h.cobrar_huesped(delta);
                }
            }
            Modo::Nucleo => {
                cc.tiempo_nucleo.fetch_add(delta, Ordering::Relaxed);
                if let Some(h) = hilo {
                    h.cobrar_nucleo(delta);
                }
            }
            Modo::Inactiva => {
                cc.tiempo_inactivo.fetch_add(delta, Ordering::Relaxed);
            }
        }
    }
    local.marca = ahora_tsc;
    local.modo = nuevo;
}

/// Tiempos de una CPU en ns.
#[derive(Clone, Copy, Debug, Default)]
pub struct TiemposCpu {
    pub usuario_ns: u64,
    pub nucleo_ns: u64,
    pub huesped_ns: u64,
    pub inactivo_ns: u64,
}

impl TiemposCpu {
    pub(super) fn de(cc: &ColaCpu) -> TiemposCpu {
        let ns = |c: u64| crate::reloj::tsc_a_ns(c);
        TiemposCpu {
            usuario_ns: ns(cc.tiempo_usuario.load(Ordering::Relaxed)),
            nucleo_ns: ns(cc.tiempo_nucleo.load(Ordering::Relaxed)),
            huesped_ns: ns(cc.tiempo_huesped.load(Ordering::Relaxed)),
            inactivo_ns: ns(cc.tiempo_inactivo.load(Ordering::Relaxed)),
        }
    }
}
