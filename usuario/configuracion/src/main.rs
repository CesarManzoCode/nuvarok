//! `configuracion.elf`. Recibe en su mensaje inicial: `configuracion` (la
//! primera conexión), `archivos` (la del dueño de la máquina), `usuarios` (la
//! sesión del dueño) y `ancla` (para `VERIFICAR`).

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;

use entorno::{configuracion::NOMBRE_CANAL, sesion};

nv::programa!(principal);

fn principal(mut inicio: nv::Inicio) -> i64 {
    if let Err(t) = teclado::cargar(inicio.programas_con_indice()) {
        nv::eprintln!("{}", t);
    }
    let [Some(primera), Some(archivos), Some(usuarios), Some(ancla)] =
        [NOMBRE_CANAL, sesion::ARCHIVOS, sesion::USUARIOS, sesion::ANCLA].map(|n| sesion::tomar_canal(&mut inicio, n))
    else {
        nv::eprintln!(
            "configuracion: el mensaje inicial no trae los cuatro canales que necesita: «{}», «{}», «{}» y «{}» (papel::CANAL)",
            NOMBRE_CANAL,
            sesion::ARCHIVOS,
            sesion::USUARIOS,
            sesion::ANCLA
        );
        return -(nv::Error::NoEncontrado as i64);
    };
    configuracion::servicio::servir(primera, archivos, usuarios, ancla)
}
