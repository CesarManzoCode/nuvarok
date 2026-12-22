//! Primitivas de cifrado compartidas por las piezas de modo usuario: AES, XTS, resúmenes, HMAC, derivación de claves y Argon2id.
//! Declaración: `docs/declaraciones/cripto.md`.
//!
//! - `aes`: AES-128, 192 y 256 (FIPS-197), con AES-NI o VAES cuando CPUID lo
//!   dice y, si no, por software en tiempo constante.
//! - `xts`: AES-XTS (IEEE 1619) por unidades de datos numeradas.
//! - `resumen`: la forma común de SHA-1, SHA-256 y SHA-512 y el que se elige
//!   por nombre (`Algoritmo`).
//! - `hmac` y `pbkdf2` (RFC 2104 y 8018).
//! - `argon2` (RFC 9106) y `blake2b` (RFC 7693).
//! - `igual_constante` y `borrar`: comparar sin delatar y borrar secretos.

#![no_std]

extern crate alloc;

pub mod aes;
mod aes_x86;
pub mod argon2;
pub mod blake2b;
pub mod hmac;
pub mod pbkdf2;
pub mod resumen;
pub mod sha1;
pub mod sha256;
pub mod sha512;
pub mod xts;

pub use hmac::hmac;
pub use pbkdf2::pbkdf2;
pub use resumen::{Algoritmo, Resumen};
pub use sha1::sha1;
pub use sha256::sha256;
pub use sha512::sha512;

use core::sync::atomic::{Ordering, compiler_fence};

/// Por qué una primitiva rechazó lo que se le pidió.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCripto {
    /// El largo de la clave no es de los que admite el algoritmo.
    LargoDeClave(usize),
    /// El motor pedido no está en este procesador.
    SinMotor(aes::Motor),
    /// PBKDF2 con cero iteraciones o con más salida de la que permite.
    Parametros,
}

impl core::fmt::Display for ErrorCripto {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ErrorCripto::LargoDeClave(n) => write!(f, "clave de {} bytes: largo que el algoritmo no admite", n),
            ErrorCripto::SinMotor(m) => write!(f, "este procesador no tiene el motor {:?}", m),
            ErrorCripto::Parametros => f.write_str("parámetros inválidos de la derivación"),
        }
    }
}

/// Compara dos secretos en un tiempo que no depende de en qué byte difieren.
/// Con largos distintos devuelve `false` sin mirar el contenido (el largo no
/// es secreto).
pub fn igual_constante(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0u8;
    for (x, y) in a.iter().zip(b) {
        d |= x ^ y;
    }
    core::hint::black_box(d) == 0
}

/// Pone en cero un secreto con escrituras que el compilador no puede quitar
/// aunque nadie vuelva a leer el búfer.
pub fn borrar(datos: &mut [u8]) {
    borrar_todo(datos);
}

/// Como [`borrar`], para cualquier arreglo de valores que admiten el cero.
pub fn borrar_todo<T: Copy + Default>(datos: &mut [T]) {
    for v in datos.iter_mut() {
        // SEGURIDAD: `v` es una referencia válida y alineada.
        unsafe { core::ptr::write_volatile(v, T::default()) };
    }
    compiler_fence(Ordering::SeqCst);
}
