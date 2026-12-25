//! Lo que comparten el cargador, el núcleo y los programas de Nuvarok.
//!
//! - `aparatos_acpi`: la interfaz de los aparatos que solo describe ACPI.
//! - `recursos_acpi`: lectura de las plantillas de recursos de ACPI.
//! - `arranque`: la información que el cargador entrega al núcleo.
//! - `llamadas`: la interfaz estable entre los programas y el núcleo.
//! - `fuente` y `texto`: la tipografía propia y el dibujo de texto sobre un
//!   framebuffer, iguales en el cargador, en el núcleo y en el pánico.
//! - `estadisticas`: el formato de bytes del árbol de estadísticas del núcleo.
//! - `elf`: lectura de archivos ELF de 64 bits (cargar programas y símbolos).
//! - `nombres`: traducción de nombres de símbolos de Rust a forma legible.
//! - `bloques`: interfaz general de un aparato de bloques y un disco en memoria.
//! - `archivos`: interfaz general de los sistemas de archivos, permisos de archivos y credenciales.
//! - `hibernacion`: formato de la imagen de hibernación (S4) y de su partición.
//! - `volcado`: formato del volcado de memoria de un fallo del núcleo.
//! - `opciones`: lectura de la línea de opciones de arranque.
//! - `paridad`: aritmética de paridad de RAID5 y RAID6.

#![no_std]

pub mod aparatos_acpi;
pub mod archivos;
pub mod arranque;
pub mod bloques;
pub mod elf;
pub mod estadisticas;
pub mod fuente;
pub mod hibernacion;
pub mod llamadas;
pub mod medicion;
pub mod nombres;
pub mod opciones;
pub mod paridad;
pub mod recursos_acpi;
pub mod texto;
pub mod volcado;
