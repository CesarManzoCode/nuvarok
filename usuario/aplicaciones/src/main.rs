//! Los programas con ventana del escritorio; el primer argumento de la sesión
//! dice cuál. Declaración: `docs/declaraciones/aplicaciones.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod base;
mod controles;
mod ventana_archivos;
mod ventana_editor;
mod ventana_monitor;
mod ventana_terminal;

use alloc::format;

use biblioteca as nv;
use entorno::sesion::{self, Sesion};

nv::programa!(principal);

fn principal(mut inicio: nv::Inicio) -> i64 {
    let mut s = match Sesion::tomar(&mut inicio) {
        Ok(s) => s,
        Err(cual) => return sesion::falta("aplicaciones", cual),
    };
    let cual = s.argumentos.first().cloned().unwrap_or_default();
    let resultado = match s.escritorio.take() {
        None => Err(format!("«{}» necesita el escritorio y no se le dio el canal «{}»", cual, sesion::ESCRITORIO)),
        Some(esc) => match cual.as_str() {
            "terminal" => ventana_terminal::correr(&s, esc),
            "archivos" => ventana_archivos::correr(&s, esc),
            "editor" => ventana_editor::correr(&s, esc),
            "monitor" => ventana_monitor::correr(&s, esc),
            _ => Err(format!("no hay un programa «{}»: terminal, archivos, editor o monitor", cual)),
        },
    };
    match resultado {
        Ok(()) => 0,
        Err(texto) => {
            nv::eprintln!("aplicaciones: {}", texto);
            if let Some(t) = &s.terminal {
                t.escribir(&format!("aplicaciones: {}\n", texto));
            }
            1
        }
    }
}
