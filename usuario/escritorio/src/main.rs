//! `escritorio.elf`: recibe la sesión y las conexiones con `video`, `usb` y, si
//! las hay, `entrada` e `integracion`.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use entorno::{Sesion, sesion};
use nv::tiempo::Duracion;

nv::programa!(principal);

/// Cuánto queda a la vista el fallo que cortó el escritorio.
const PAUSA_DEL_FALLO: u64 = 15;

fn principal(mut inicio: nv::Inicio) -> i64 {
    if let Err(t) = teclado::cargar(inicio.programas_con_indice()) {
        nv::eprintln!("{}", t);
    }
    let video = sesion::tomar_canal(&mut inicio, sesion::VIDEO);
    let usb = sesion::tomar_canal(&mut inicio, sesion::USB);
    let entrada = sesion::tomar_canal(&mut inicio, sesion::ENTRADA);
    let bloqueo = sesion::tomar_canal(&mut inicio, sesion::BLOQUEO);
    let integracion = sesion::tomar_canal(&mut inicio, sesion::INTEGRACION);
    let sesion = match Sesion::tomar(&mut inicio) {
        Ok(s) => s,
        Err(cual) => return sesion::falta("escritorio", cual),
    };
    let Some(video) = video else { return sesion::falta("escritorio", sesion::VIDEO) };
    let Some(usb) = usb else { return sesion::falta("escritorio", sesion::USB) };
    match escritorio::principal::correr(sesion, video, usb, entrada, bloqueo, integracion) {
        Ok(()) => 0,
        Err(causa) => {
            // La pantalla ya volvió a la consola, pero `sistema` la limpia
            // cuando este programa termina: antes se deja leer el fallo (D-035).
            nv::eprintln!("escritorio: {}", causa);
            nv::eprintln!("escritorio: se vuelve a la consola en {} segundos", PAUSA_DEL_FALLO);
            nv::hilo::dormir(Duracion::desde_s(PAUSA_DEL_FALLO));
            1
        }
    }
}
