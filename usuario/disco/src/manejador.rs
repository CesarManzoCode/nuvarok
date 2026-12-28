//! El servicio de discos como función de biblioteca.
//!
//! `servir` es todo el servicio: la usan `main.rs` (cuando el servicio corre
//! como programa propio) y el `anfitrion` (cuando corre en un hilo junto a
//! otros manejadores que comparten con él un grupo de aislamiento de la
//! IOMMU). Lo que hace no depende de quién lo llame.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::catalogo::Cliente as Catalogo;
use nv::{Canal, Recurso, eprintln};

use crate::servicio::Servicio;

/// Corre el servicio de discos en el hilo que lo llama: toma del administrador
/// los controladores de almacenamiento por la conexión `administrador`, sus
/// módulos del `catalogo`, atiende a los clientes por `canal` (su primera
/// conexión, la que puede escribir) y no vuelve mientras el servicio viva. Con
/// `recursos` (`RECURSOS`) le concede lo suyo a un IDE en modo compatible.
/// Si no puede arrancar o el puerto falla, lo escribe completo en pantalla y
/// devuelve `-(Error)`.
pub fn servir(canal: Canal, administrador: Canal, catalogo: Option<Arc<Catalogo>>, recursos: Vec<(String, Recurso)>) -> i64 {
    match Servicio::iniciar(canal, administrador, catalogo, recursos) {
        Ok(mut servicio) => servicio.atender(),
        Err((que, e)) => {
            eprintln!("disco: {}: {} ({:?})", que, e.nombre(), e);
            -(e as i64)
        }
    }
}
