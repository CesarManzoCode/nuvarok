//! El servicio de red como función de biblioteca.
//!
//! `servir` es todo el servicio: la usan `main.rs` (cuando el servicio corre
//! como programa propio) y el `anfitrion` (cuando corre en un hilo junto a
//! otros manejadores que comparten con él un grupo de aislamiento de la
//! IOMMU). Lo que hace no depende de quién lo llame, salvo en un punto: la
//! Ethernet no se toca si su grupo de aislamiento tiene almacenamiento,
//! pantalla o USB que maneja otro dueño; el `anfitrion` le dice, con
//! `servir_en_anfitrion`, cuáles de esas funciones maneja él mismo.

use alloc::vec::Vec;

use biblioteca as nv;
use nv::{Canal, eprintln};

use crate::servicio::{Servicio, VecinoPropio};

/// Corre el servicio de red en el hilo que lo llama: atiende a los clientes
/// por `canal` (su primer cliente) y, si hay `administrador` (una conexión con
/// el administrador de aparatos), le pide el Ethernet; sin él sigue sin
/// Ethernet integrada (solo interfaces externas). No vuelve mientras el
/// servicio viva. Si no puede arrancar, lo escribe completo en pantalla y
/// devuelve `-(Error)`.
pub fn servir(canal: Canal, administrador: Option<Canal>) -> i64 {
    servir_en_anfitrion(canal, administrador, None, Vec::new())
}

/// Como `servir`, para quien corre varios manejadores en un proceso:
/// `vecino_propio` dice si una función del grupo de aislamiento de la
/// Ethernet la maneja ese mismo proceso (entonces el grupo tiene un solo
/// dueño y no frena a la Ethernet). `conexiones_propias` son extremos de canal
/// que el anfitrión le da de otros manejadores de su proceso (por ejemplo
/// `usb`, para registrar interfaces RNDIS): `red` los atiende como una
/// conexión más.
pub fn servir_en_anfitrion(
    canal: Canal,
    administrador: Option<Canal>,
    vecino_propio: Option<VecinoPropio>,
    conexiones_propias: Vec<Canal>,
) -> i64 {
    match Servicio::nuevo(canal, administrador, vecino_propio, conexiones_propias) {
        Ok(mut servicio) => servicio.atender(),
        Err((que, e)) => {
            eprintln!("red: {}: {} ({:?})", que, e.nombre(), e);
            -(e as i64)
        }
    }
}
