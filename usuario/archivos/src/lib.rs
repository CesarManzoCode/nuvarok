//! El servicio de archivos de modo usuario: árbol de nombres, montajes y
//! permisos de archivos; caché de páginas y de bloques con escritura
//! diferida; el protocolo, el cliente y el sistema de archivos en memoria.
//! Declaración: `docs/declaraciones/archivos.md`.
//!
//! El servicio habla con cada formato de volumen (FAT, ext4, Btrfs y NTFS) solo por la interfaz `comun::archivos::SistemaArchivos`
//! (por número de nodo) y los monta sobre su caché de bloques; todo lo que
//! tiene que ver con nombres, rutas, enlaces simbólicos, montajes y permisos
//! de usuario lo hace él, igual para todos los formatos.
//!
//! - `protocolo`: operaciones y forma en bytes de todo lo que viaja por los
//!   canales (zona protegida). Con `cliente` y `codec` vive en la biblioteca
//!   `archivos-cliente`, reexportada aquí.
//! - `cliente`: `Cliente` sobre un canal con el servicio, `Archivo` y
//!   `ArchivoMapeado`.
//! - `memfs`: el sistema de archivos en memoria (la raíz y lo temporal).
//! - `bloques`: la caché de bloques con escritura diferida y el aparato sobre
//!   un objeto de memoria.
//! - `paginas`: la caché de páginas de los archivos.
//! - `marcos`: la memoria de las dos cachés. `escritor` y `lector`: los hilos que
//!   escriben y leen en un disco sin detener al servicio.
//! - `formatos`: los formatos que se saben montar y cómo sumar otro.
//! - `codec`: lectura y escritura de los mensajes.
//! - El resto (`servicio`, `nombres`, `montajes`, `operaciones`, `mapeos`)
//!   es el servicio mismo; lo corre `manejador::servir`.

#![no_std]

extern crate alloc;

pub use archivos_cliente::{cliente, codec, protocolo, versiones};

pub mod bloques;
pub mod discos;
pub mod estado;
pub mod formatos;
pub mod manejador;
pub mod memfs;
pub mod paginas;
pub mod servicio;

mod candados;
mod escritor;
mod extendidos;
mod lector;
mod mapeos;
mod marcos;
mod montajes;
mod nombres;
mod operaciones;
mod tramo;

pub use cliente::{Archivo, ArchivoMapeado, Cliente, MontajeExplicado, OpcionesMontar};
pub use estado::{Fallo, Propiedad};
pub use formatos::{Explicacion, FalloMontaje, Formato, formatos_del_sistema};
pub use manejador::{servir, servir_con};
pub use protocolo::{ErrorServicio, NOMBRE_CANAL};
pub use servicio::Servicio;
