//! USB Power Delivery 3.2 (compatible con 2.0): mensajes, objetos de datos de
//! potencia, mensajes propios del fabricante (VDM) y la máquina de políticas de
//! fuente y de sumidero.
//!
//! No toca hardware ni reloj. Quien maneja el puerto (un controlador de CC como
//! un TCPC) le entrega lo que pasa (`Motor::recibido`, `transmitido`, `tiempo`…)
//! con el instante en milisegundos, y ejecuta las `Accion`es que saca con
//! `Motor::acciones`, en orden. El GoodCRC y los reintentos son del hardware.
//!
//! **Seguridad eléctrica**: como sumidero nunca pide más de lo que dice el
//! `Perfil` que le dieron, y sin perfil del equipo pide 5 V (`Perfil::seguro`).
//! Como fuente solo ofrece los PDO que le dieron.

#![no_std]

extern crate alloc;

pub mod mensaje;
pub mod motor;
pub mod pdo;
pub mod plazos;
pub mod vdm;

pub use mensaje::{Cabecera, Mensaje, Sop};
pub use motor::{Accion, Config, Datos, Energia, Motor, Rp, Suceso};
pub use pdo::{Pdo, Perfil, Peticion};
