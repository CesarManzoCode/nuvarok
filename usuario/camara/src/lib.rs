//! El servicio `camara`: cámaras, capturadoras y sintonizadores de TV, con los
//! módulos de `usuario/controladores/camara`. Junta las piezas de las cámaras
//! de portátil (receptor, sensor, energía), convierte formatos, revela la
//! imagen de los sensores crudos, separa el transporte de la televisión y
//! aplica los permisos del dueño por programa.
//!
//! Declaración: `docs/declaraciones/camara.md`.
//!
//! # Mensaje inicial
//! `papel::CANAL`: el del servicio (`NOMBRE_CANAL`, la conexión del dueño), el
//! administrador y el catálogo. `papel::RECURSO`: el de energía y los de
//! `RECURSOS`.

#![no_std]

extern crate alloc;

pub mod audio;
pub mod bmp;
pub mod canales;
mod camaras;
pub mod cliente;
mod crudo;
mod imagen;
pub mod mjpeg;
pub mod permisos;
pub mod protocolo;
mod servicio;
mod teclas;
pub mod ts;
mod tv;

use biblioteca::interfaz::TipoRecurso;

pub use cliente::Cliente;
pub use servicio::servir;

/// Nombre del canal de servicio (`papel::CANAL`) en el mensaje inicial.
pub const NOMBRE_CANAL: &str = "camara";
/// Nombre del canal con el administrador de aparatos en el mensaje inicial.
pub const NOMBRE_CANAL_ADMINISTRADOR: &str = "administrador";
/// El recurso ACPI, para leer la placa en el SMBIOS. Con nombre propio: en un
/// anfitrión cada recurso va a un solo manejador.
pub const RECURSO_EQUIPO: &str = "equipo-camara";
pub const RECURSOS: [(TipoRecurso, &str); 1] = [(TipoRecurso::Acpi, RECURSO_EQUIPO)];
