//! El servicio que descarga, instala y quita las distribuciones de Linux y sus
//! gestores de paquetes (puntos 24 y 25, D-028, D-034 y D-044). Contrato:
//! `entorno::distribuciones`. Declaración: `docs/declaraciones/distribuciones.md`.
//!
//! Recibe en su mensaje inicial: `distribuciones` (la primera conexión),
//! `archivos` (la del dueño de la máquina), `red`, `ancla` (para `VERIFICAR`)
//! y `configuracion`.

#![no_std]
#![no_main]

extern crate alloc;

mod ajustes;
mod arbol;
mod avance;
mod catalogo;
mod conf;
mod fuentes;
mod json;
mod recetas;
mod servicio;
mod web;

use biblioteca as nv;
use entorno::distribuciones::NOMBRE_CANAL;
use entorno::sesion::{self, tomar_canal};

nv::programa!(principal);

fn principal(mut inicio: nv::Inicio) -> i64 {
    let primera = tomar_canal(&mut inicio, NOMBRE_CANAL);
    let archivos = tomar_canal(&mut inicio, sesion::ARCHIVOS);
    let (Some(primera), Some(archivos)) = (primera, archivos) else {
        nv::eprintln!(
            "distribuciones: el mensaje inicial tiene que traer los canales «{}» y «{}» (del dueño) (papel::CANAL)",
            NOMBRE_CANAL,
            sesion::ARCHIVOS
        );
        return -(nv::Error::NoEncontrado as i64);
    };
    // Sin red no se instala, sin ancla nada protegido se abre y sin
    // configuración valen los ajustes de fábrica: se sigue sirviendo.
    let red = tomar_canal(&mut inicio, sesion::RED);
    let ancla = tomar_canal(&mut inicio, sesion::ANCLA);
    let configuracion = tomar_canal(&mut inicio, sesion::CONFIGURACION);
    servicio::servir(primera, archivos, red, ancla, configuracion)
}
