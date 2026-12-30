//! Los programas con ventana del escritorio; el primer argumento de la sesión
//! dice cuál. Declaración: `docs/declaraciones/aplicaciones.md`.
//! `linux <distribucion> <orden…>` abre una aplicación de Linux con ventana
//! propia y `terminal <distribucion> <orden…>` una de terminal.

#![no_std]
#![no_main]

extern crate alloc;

mod base;
mod controles;
mod dedo;
mod estilos;
mod imprimir;
mod linux;
mod tv;
mod tv_sonido;
mod ventana_archivos;
mod ventana_bluetooth;
mod ventana_camara;
mod ventana_distribuciones;
mod ventana_editor;
mod ventana_huella;
mod ventana_impresion;
mod ventana_modem;
mod ventana_monitor;
mod ventana_pantallas;
mod ventana_raid;
mod ventana_terminal;
mod ventana_wifi;

use alloc::boxed::Box;
use alloc::format;

use biblioteca as nv;
use entorno::sesion::{self, Sesion};

nv::programa!(principal);

fn principal(mut inicio: nv::Inicio) -> i64 {
    let mut tomada = match Sesion::tomar(&mut inicio) {
        Ok(s) => s,
        Err(cual) => return sesion::falta("aplicaciones", cual),
    };
    let escritorio = tomada.escritorio.take();
    let s: &'static Sesion = Box::leak(Box::new(tomada));
    let cual = s.argumentos.first().cloned().unwrap_or_default();
    let mut codigo = 0;
    let resultado = match escritorio {
        None => Err(format!("«{}» necesita el escritorio y no se le dio el canal «{}»", cual, sesion::ESCRITORIO)),
        Some(esc) => match preparar(s, &cual) {
            "terminal" => ventana_terminal::correr(s, esc),
            "archivos" => ventana_archivos::correr(s, esc),
            "bluetooth" => ventana_bluetooth::correr(s, esc),
            "editor" => ventana_editor::correr(s, esc),
            "monitor" => ventana_monitor::correr(s, esc),
            "wifi" => ventana_wifi::correr(s, esc),
            "camara" => ventana_camara::correr(s, esc),
            "modem" => ventana_modem::correr(s, esc),
            "pantallas" => ventana_pantallas::correr(s, esc),
            "raid" => ventana_raid::correr(s, esc),
            "impresoras" => ventana_impresion::correr(s, esc),
            "distribuciones" => ventana_distribuciones::correr(s, esc),
            "huellas" => ventana_huella::correr(s, esc),
            "linux" => linux::correr_aparte(s, &esc, s.argumentos.get(1..).unwrap_or_default()).map(|c| codigo = c),
            _ => Err(format!("no hay un programa «{}»: terminal, archivos, editor, monitor, wifi, camara, modem, pantallas, impresoras, raid, distribuciones, bluetooth, huellas o linux", cual)),
        },
    };
    match resultado {
        Ok(()) => codigo,
        Err(texto) => {
            nv::eprintln!("aplicaciones: {}", texto);
            if let Some(t) = &s.terminal {
                t.escribir(&format!("aplicaciones: {}\n", texto));
            }
            1
        }
    }
}

/// Deja la sesión al alcance de `App::nueva` y devuelve el nombre del programa.
fn preparar<'a>(s: &'static Sesion, cual: &'a str) -> &'a str {
    base::preparar(s, cual);
    cual
}
