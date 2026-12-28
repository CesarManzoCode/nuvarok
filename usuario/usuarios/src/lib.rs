//! El servicio de usuarios y permisos de Nuvarok: la base de usuarios y
//! grupos, las contraseñas, las sesiones y los derechos con nombre.
//! Declaración: `docs/declaraciones/usuarios.md`.
//!
//! Es una pieza de modo usuario encima de la base (D-030): no agrega nada al
//! núcleo. Guarda todo en archivos de texto a través del servicio `archivos`
//! (nunca en un disco directo) y le pide a ese servicio, con la operación de
//! crear conexiones con otra credencial, la conexión de cada sesión: **la
//! identidad de un programa es la conexión que tiene**, nunca algo que el
//! programa diga de sí mismo. Al cerrarse la sesión revoca esa conexión con
//! la operación de revocar de `archivos`.
//!
//! - `modelo`: usuarios, grupos, derechos y las reglas de la base.
//! - `formato`: el texto en que se guarda la base.
//! - `almacen`: leer y guardar la base por `archivos`.
//! - `contrasenas`: cómo se guarda una contraseña, con `argon2` y `blake2b`
//!   de la caja `cripto`.
//! - `protocolo`: lo que viaja por los canales (zona protegida).
//! - `cliente`: `Cliente` sobre un canal con el servicio.
//! - `errores`: los errores y cómo viajan.
//! - `servicio`: el servicio mismo; lo corre `servir`.
//!
//! Lo que queda para otras piezas de la lista: el super sudo y el ancla de
//! seguridad (punto 17) se suman encima de este servicio.

#![no_std]

extern crate alloc;

pub mod almacen;
pub mod cliente;
pub mod contrasenas;
pub mod errores;
pub mod formato;
pub mod huella;
pub mod modelo;
pub mod protocolo;
pub mod servicio;

/// Argon2id y BLAKE2b viven en `cripto`; se siguen ofreciendo desde aquí.
pub use cripto::{argon2, blake2b};

use biblioteca::{Canal, Error, eprintln};

pub use cliente::{Cliente, ErrorServicio};
pub use errores::ErrorUsuarios;
pub use protocolo::{EstadoHuella, NOMBRE_ARCHIVOS, NOMBRE_CANAL, NOMBRE_PLATAFORMA, PasoHuella};
pub use servicio::{Configuracion, Servicio};

/// Corre el servicio en el hilo que lo llama: atiende a sus clientes por
/// `canal` (la primera conexión) y usa `archivos`, la conexión del dueño de la
/// máquina con el servicio de archivos. No vuelve mientras el servicio viva.
/// Si no puede arrancar, lo escribe completo en pantalla y devuelve
/// `-(Error)`.
pub fn servir(canal: Canal, archivos: Canal) -> i64 {
    servir_con(canal, archivos, Configuracion::predeterminada())
}

/// Como `servir`, con la configuración que se pida.
pub fn servir_con(canal: Canal, archivos: Canal, configuracion: Configuracion) -> i64 {
    servir_con_plataforma(canal, archivos, None, configuracion)
}

/// Como `servir_con`, y además con la conexión con `plataforma` si hay lector
/// de huella que usar.
pub fn servir_con_plataforma(canal: Canal, archivos: Canal, plataforma: Option<Canal>, configuracion: Configuracion) -> i64 {
    match Servicio::nuevo(canal, archivos, configuracion) {
        Ok(mut servicio) => {
            if let Some(p) = plataforma {
                servicio.conectar_plataforma(p);
            }
            servicio.atender()
        }
        Err(e) => {
            eprintln!("usuarios: no arranca: {}", e);
            -(Error::Interno as i64)
        }
    }
}
