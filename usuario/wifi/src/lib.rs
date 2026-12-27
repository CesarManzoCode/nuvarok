//! Wi-Fi en modo usuario: el servicio `wifi`, su protocolo y su cliente.
//!
//! El servicio maneja las tarjetas con los módulos que el catálogo les asigna
//! (`controlador::familias::wifi`), lleva con ellos la parte alta de 802.11
//! (`wifi-80211`) y la seguridad (`wifi-seguridad`), y ofrece cada tarjeta a `red`
//! como una interfaz Ethernet. Declaración: `docs/declaraciones/wifi.md`.
//!
//! - `protocolo` y `cliente`: lo que usan los demás programas.
//! - `servicio`: tarjetas, clientes, interfaces y energía.
//! - `radio`: una tarjeta; `buscar`, `conexion`, `estancia`, `propio`, `datos` y
//!   `vista` son sus partes, y `llavero` sus claves.
//! - `guardadas`: las redes guardadas, cifradas en `/sistema/wifi`.

#![no_std]

extern crate alloc;

pub mod cliente;
pub mod del_equipo;
pub mod mando;
pub mod protocolo;

mod buscar;
mod conexion;
mod datos;
mod direccion;
mod estancia;
mod guardadas;
mod llavero;
mod propio;
mod radio;
mod servicio;
mod vista;

use alloc::sync::Arc;

use biblioteca::{Canal, Memoria};
use controlador::catalogo::Cliente as Catalogo;

pub use cliente::{Cliente, Suscripcion};
pub use controlador::gestor::VecinoPropio;
pub use protocolo::{NOMBRE_CANAL, NOMBRE_CANAL_ADMINISTRADOR};

/// Corre el servicio en el hilo que lo llama; vuelve si se cierra `canal`, su
/// primera conexión. Sin administrador o sin catálogo atiende igual, sin
/// tarjetas; sin `red`, las tarjetas se conectan pero nadie recibe sus datos.
/// `del_equipo` es el archivo `del_equipo::ARCHIVO`, si llegó.
pub fn servir(canal: Canal, administrador: Option<Canal>, catalogo: Option<Arc<Catalogo>>, red: Option<Canal>, del_equipo: Option<Memoria>) -> i64 {
    servicio::correr(canal, administrador, catalogo, red, del_equipo, None)
}

/// Como `servir`, dentro de un `anfitrion`: `vecino` dice si una función del grupo de
/// aislamiento de la tarjeta la maneja este mismo proceso.
pub fn servir_en_anfitrion(
    canal: Canal,
    administrador: Option<Canal>,
    catalogo: Option<Arc<Catalogo>>,
    red: Option<Canal>,
    del_equipo: Option<Memoria>,
    vecino: VecinoPropio,
) -> i64 {
    servicio::correr(canal, administrador, catalogo, red, del_equipo, Some(vecino))
}
