//! El servicio `bluetooth`: el protocolo con sus clientes, el cliente y los
//! perfiles que corren dentro del servicio.

#![no_std]

extern crate alloc;

pub mod cliente;
pub mod codecs;
pub mod gattcache;
pub mod presentacion;
pub mod objetos;
pub mod perfil;
pub mod perfiles;
pub mod protocolo;

pub use bluetooth_pila::datos::{Direccion, TipoDireccion, Uuid};
pub use bluetooth_pila::seguridad::{Capacidad, Pregunta, Respuesta};
pub use cliente::Cliente;
pub use protocolo::{Aparato, Aviso, Estado, NOMBRE_ARCHIVO, NOMBRE_CANAL};
