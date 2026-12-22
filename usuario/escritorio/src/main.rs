//! `escritorio.elf`: recibe la sesión y las conexiones con `video` y `usb`.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use entorno::{Sesion, sesion};

nv::programa!(principal);

fn principal(mut inicio: nv::Inicio) -> i64 {
    let video = sesion::tomar_canal(&mut inicio, sesion::VIDEO);
    let usb = sesion::tomar_canal(&mut inicio, sesion::USB);
    let sesion = match Sesion::tomar(&mut inicio) {
        Ok(s) => s,
        Err(cual) => return sesion::falta("escritorio", cual),
    };
    let Some(video) = video else { return sesion::falta("escritorio", sesion::VIDEO) };
    let Some(usb) = usb else { return sesion::falta("escritorio", sesion::USB) };
    // Para decirlo donde se escribió `escritorio`, ya devuelta la pantalla.
    let terminal = sesion.terminal.as_ref().and_then(|t| t.canal().duplicar_igual().ok());
    match escritorio::principal::correr(sesion, video, usb) {
        Ok(()) => 0,
        Err(causa) => {
            nv::eprintln!("escritorio: {}", causa);
            if let Some(t) = terminal {
                let t = nv::Canal::desde_manija(t);
                let _ = t.escribir(alloc::format!("escritorio: {}\n", causa).as_bytes());
            }
            1
        }
    }
}
