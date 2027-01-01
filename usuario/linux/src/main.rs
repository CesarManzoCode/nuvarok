//! La personalidad de Linux (`linux.elf`): corre los programas de Linux tal
//! cual, atendiendo sus llamadas al sistema con lo que ofrecen el núcleo y
//! los servicios de Nuvarok (puntos 21 a 25, D-016, D-031, D-044).
//!
//! Una instancia por sesión. Es un proceso con huésped cuya zona anfitriona
//! es todo este programa; cada espacio de direcciones de Linux es otro
//! proceso del núcleo que la comparte (y comparte la tabla de manijas) y trae
//! su propia zona huésped. Los hilos de Linux son hilos del núcleo que entran
//! al programa con `HuespedEntrar` y salen aquí con cada llamada, fallo o
//! aviso. Nadie termina un proceso del núcleo desde fuera: a un hilo se le
//! pide morir y él sale, para que no deje candados tomados.
//!
//! Declaración: `docs/declaraciones/linux.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod aplicaciones;
mod archivo;
mod archivos;
mod avisos;
mod buses;
mod camara;
mod contexto;
mod descriptores;
mod despacho;
mod errno;
mod esqueleto;
mod espera;
mod eventos;
mod hilo;
mod memoria;
mod mundo;
mod pantalla;
mod proceso;
mod procesos;
mod reactor;
mod red;
mod senales;
mod servicio;
mod sistema;
mod sonido;
mod terminal;
mod usuario;

use biblioteca as nv;

nv::programa!(principal);

fn principal(inicio: nv::Inicio) -> i64 {
    servicio::correr(inicio)
}
