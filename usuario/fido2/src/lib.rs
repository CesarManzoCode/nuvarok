//! FIDO para programas: CTAP 2.1 (credenciales, aserciones, PIN, credenciales
//! guardadas en la llave, configuración) y CTAP1/U2F, sobre una `LlaveFido`, y
//! la comprobación de lo que la llave firma.
//!
//! Declaración: `docs/declaraciones/fido2.md`.

#![no_std]

extern crate alloc;

pub mod atestacion;
pub mod blobs;
pub mod cbor;
pub mod ctap2;
pub mod gestion;
pub mod huellas;
pub mod pin;
pub mod u2f;

use alloc::format;

use controlador::{Causa, Fallo};

pub use controlador::familias::periferico::LlaveFido;

/// Las órdenes de CTAPHID que llevan lo de dentro.
pub const CTAPHID_MSG: u8 = 0x03;
pub const CTAPHID_CBOR: u8 = 0x10;

/// Lo que hay que esperar cuando la llave puede pedir un toque.
pub const PLAZO_TOQUE_MS: u32 = 30_000;
/// Lo que contesta sola.
pub const PLAZO_MS: u32 = 3_000;

/// El nombre de un estado de CTAP.
pub fn nombre_estado(e: u8) -> &'static str {
    match e {
        0x01 => "orden desconocida",
        0x02 => "parámetro inválido",
        0x03 => "largo inválido",
        0x05 => "venció el plazo",
        0x06 => "canal ocupado",
        0x11 => "tipo CBOR inesperado",
        0x12 => "CBOR inválido",
        0x14 => "falta un parámetro",
        0x15 => "se pasó un límite",
        0x17 => "no caben más huellas",
        0x19 => "ya hay una de esas credenciales",
        0x22 => "credencial inválida",
        0x26 => "algoritmo que la llave no tiene",
        0x27 => "operación negada",
        0x28 => "no caben más credenciales",
        0x2b => "opción que la llave no tiene",
        0x2c => "opción inválida",
        0x2d => "cancelado",
        0x2e => "no hay credenciales para esto",
        0x2f => "nadie tocó la llave a tiempo",
        0x30 => "no permitido ahora",
        0x31 => "PIN equivocado",
        0x32 => "PIN bloqueado: solo queda restablecer la llave",
        0x33 => "autorización de PIN rechazada",
        0x34 => "tres PIN seguidos equivocados: hay que sacar y volver a poner la llave",
        0x35 => "la llave no tiene PIN",
        0x36 => "esto pide el PIN",
        0x37 => "PIN que no cumple la política de la llave",
        0x39 => "pedido demasiado grande",
        0x3a => "venció el plazo de la acción",
        0x3b => "hace falta un toque",
        0x3c => "verificación propia bloqueada",
        0x3d => "comprobación de integridad fallida",
        0x3e => "suborden desconocida",
        0x3f => "no se verificó a la persona",
        0x40 => "permiso no autorizado",
        _ => "error de la llave",
    }
}

/// El fallo de un estado que no es cero. El estado queda en el texto, y
/// `estado_de` lo recupera.
pub fn fallo_estado(e: u8) -> Fallo {
    let causa = match e {
        0x01 | 0x26 | 0x2b => Causa::NoSoportado,
        0x05 | 0x2f | 0x3a => Causa::PlazoVencido,
        0x28 => Causa::Lleno,
        _ => Causa::Rechazado,
    };
    Fallo::nuevo(causa, format!("{} (CTAP {:#04x})", nombre_estado(e), e))
}

/// El estado de CTAP de un fallo que vino de la llave.
pub fn estado_de(f: &Fallo) -> Option<u8> {
    let (_, resto) = f.texto.rsplit_once("(CTAP 0x")?;
    u8::from_str_radix(resto.get(..2)?, 16).ok()
}

/// Bytes al azar del núcleo.
pub(crate) fn azar(destino: &mut [u8]) -> Result<(), Fallo> {
    biblioteca::llamada::azar_obtener(destino).map_err(|e| Fallo::sistema("pedir bytes al azar", e))
}
