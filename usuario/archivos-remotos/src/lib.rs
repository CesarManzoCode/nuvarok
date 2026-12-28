//! Un sistema de archivos que está en otro proceso, por un canal. Quien lo
//! tiene llama a [`servir`]; quien lo usa crea un [`Cliente`], que es un
//! `SistemaArchivos` como los demás. Así `archivos` monta las carpetas que
//! comparte la máquina anfitriona, que las atiende el controlador de ese
//! anfitrión.
//!
//! Cada operación es una llamada con plazo. Si el otro lado no contesta, la
//! conexión se da por perdida y lo que siga falla al momento: un anfitrión que
//! se cuelga no deja colgado a `archivos`.
//!
//! Petición: `[operación u32][sus datos]`. Respuesta: `[0 u32][resultado]` o
//! `[código u32][número u64]`. Todo en el orden de la máquina, sin relleno.

#![no_std]

extern crate alloc;

mod cliente;
mod servidor;
mod traza;

pub use cliente::Cliente;
pub use servidor::servir;

/// Lo que viaja como mucho de datos de un archivo en un mensaje.
pub const TROZO: usize = 32 * 1024;

mod operacion {
    pub const PRESENTAR: u32 = 1;
    pub const VOLUMEN: u32 = 2;
    pub const VACIAR: u32 = 3;
    pub const ASEGURAR: u32 = 4;
    pub const BUSCAR: u32 = 5;
    pub const ATRIBUTOS: u32 = 6;
    pub const LEER_SIMBOLICO: u32 = 7;
    pub const LEER_DIRECTORIO: u32 = 8;
    pub const LEER: u32 = 9;
    pub const ESCRIBIR: u32 = 10;
    pub const TRUNCAR: u32 = 11;
    pub const CAMBIAR: u32 = 12;
    pub const CREAR: u32 = 13;
    pub const CREAR_SIMBOLICO: u32 = 14;
    pub const ENLAZAR: u32 = 15;
    pub const DESENLAZAR: u32 = 16;
    pub const QUITAR_DIRECTORIO: u32 = 17;
    pub const RENOMBRAR: u32 = 18;
    pub const LIBERAR: u32 = 19;
}
