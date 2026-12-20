//! Depuración por red: lo que comparten el programa `depuracion-red`, quien
//! lo lanza y la herramienta del lado de Arch (`puente-depuracion`).
//!
//! - `protocolo`: el flujo sin pérdidas y autenticado sobre UDP, y
//!   `autenticacion`: SHA-256, HMAC-SHA-256 y la ventana contra repeticiones
//!   (los dos los incluye también la herramienta, que no puede depender de
//!   la biblioteca de Nuvarok).
//! - `entrega`: los nombres de lo que trae el mensaje inicial del programa.

#![no_std]

extern crate alloc;

pub mod autenticacion;
pub mod protocolo;

/// Lo que recibe `depuracion-red` en su mensaje inicial.
pub mod entrega {
    /// Conexión con el servicio `red` (`papel::CANAL`).
    pub const RED: &str = "red";
    /// Recurso con la parte `Depuracion` (`papel::RECURSO`, índice
    /// `TipoRecurso::Depuracion`).
    pub const DEPURACION: &str = "depuracion";
    /// Opcional (`papel::CANAL`): por él avisa una sola vez si quedó listo o
    /// por qué no arrancó (`mensaje_estado`).
    pub const ESTADO: &str = "estado";
}

/// Aviso por el canal `estado`: 8 bytes en el orden del procesador,
/// `error: u32` (0 = listo; si no, el número de `Error` que lo impidió;
/// `Error::NoEncontrado` = la depuración por red está apagada porque el
/// usuario no arrancó con la opción `depuracion_red=<clave>`) y
/// `puerto: u16` (el UDP en que escucha), más 2 de relleno.
pub fn mensaje_estado(error: u32, puerto: u16) -> [u8; 8] {
    let mut m = [0u8; 8];
    m[0..4].copy_from_slice(&error.to_ne_bytes());
    m[4..6].copy_from_slice(&puerto.to_ne_bytes());
    m
}

/// Lee un aviso de `mensaje_estado`: (error, puerto).
pub fn leer_estado(m: &[u8]) -> Option<(u32, u16)> {
    if m.len() != 8 {
        return None;
    }
    Some((u32::from_ne_bytes([m[0], m[1], m[2], m[3]]), u16::from_ne_bytes([m[4], m[5]])))
}

/// Nombre del archivo del programa en el paquete de arranque.
pub const ARCHIVO: &str = "depuracion-red.elf";
