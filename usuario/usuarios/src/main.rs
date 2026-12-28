//! Servicio de usuarios y permisos (modo usuario).
//!
//! Lo arranca `inicio` con `biblioteca::lanzar`, con dos canales en su mensaje
//! inicial (`papel::CANAL`): `usuarios`, la primera conexión con el servicio,
//! y `archivos`, la conexión del dueño de la máquina con el servicio de
//! archivos (con ella prepara su directorio, da la sesión del dueño y crea su
//! propia conexión delegada). Sin alguno de los dos termina con
//! `-(NoEncontrado)`. Puede traer un tercero, `plataforma` (la familia de
//! `buses`), para entrar con huella.
//!
//! Todo el servicio es `usuarios::servir`; este programa solo lee su mensaje
//! inicial y lo llama.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, eprintln};

use usuarios::{Configuracion, NOMBRE_ARCHIVOS, NOMBRE_CANAL, NOMBRE_PLATAFORMA, servir_con_plataforma};

nv::programa!(principal);

fn canal_de(inicio: &mut Inicio, nombre: &str) -> Option<Canal> {
    match inicio.tomar_papel(papel::CANAL, Some(nombre)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => None,
    }
}

fn principal(mut inicio: Inicio) -> i64 {
    let (Some(canal), Some(archivos)) = (canal_de(&mut inicio, NOMBRE_CANAL), canal_de(&mut inicio, NOMBRE_ARCHIVOS)) else {
        eprintln!(
            "usuarios: el mensaje inicial no trae los dos canales que necesita: «{}» (papel::CANAL, la primera conexión con el servicio) y «{}» (papel::CANAL, la conexión del dueño de la máquina con el servicio de archivos)",
            NOMBRE_CANAL, NOMBRE_ARCHIVOS
        );
        return -(Error::NoEncontrado as i64);
    };
    let plataforma = canal_de(&mut inicio, NOMBRE_PLATAFORMA);
    servir_con_plataforma(canal, archivos, plataforma, Configuracion::predeterminada())
}
