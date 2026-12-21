//! Servicio de archivos (modo usuario).
//!
//! Lo arranca `inicio` con `biblioteca::lanzar`, con un canal en su mensaje
//! inicial (`papel::CANAL`) de nombre `archivos`: la conexión del dueño de la
//! máquina, la primera y la que da las demás (`Cliente::crear_conexion`). Si
//! el mensaje trae el grupo raíz (`papel::GRUPO_RAIZ`), el servicio atiende
//! la presión de memoria de ese grupo; si trae el recurso de energía, lleva
//! todo al medio antes de dormir. Sin el canal termina con
//! `-(NoEncontrado)`.
//!
//! Todo el servicio es `archivos::servir`; este programa solo lee su mensaje
//! inicial y lo llama. No escribe en la consola salvo para mostrar un fallo.

#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, eprintln};

use archivos::protocolo::NOMBRE_CANAL;
use archivos::servir;

nv::programa!(principal);

fn principal(mut inicio: Inicio) -> i64 {
    nv::energia::iniciar_desde(&mut inicio);
    let canal = match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Canal::desde_manija(m.manija),
        _ => {
            eprintln!("archivos: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL);
            return -(Error::NoEncontrado as i64);
        }
    };
    let grupo = inicio.tomar_grupo_raiz();
    if grupo.is_none() {
        eprintln!("archivos: el mensaje inicial no trae el grupo (papel::GRUPO_RAIZ): no atenderá la presión de memoria");
    }
    servir(canal, grupo)
}
