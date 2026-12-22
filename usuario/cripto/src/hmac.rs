//! HMAC (RFC 2104) con cualquiera de los resúmenes.

use alloc::vec::Vec;

use crate::resumen::{Algoritmo, BLOQUE_MAXIMO, LARGO_MAXIMO, Resumen};
use crate::sha1::Sha1;
use crate::sha256::Sha256;
use crate::sha512::Sha512;

/// Un HMAC con la clave ya absorbida: clonarlo evita volver a procesarla, que
/// es la mitad del trabajo de PBKDF2.
#[derive(Clone)]
pub struct Hmac<R: Resumen> {
    interior: R,
    exterior: R,
}

impl<R: Resumen> Hmac<R> {
    pub fn nuevo(clave: &[u8]) -> Hmac<R> {
        let mut k = [0u8; BLOQUE_MAXIMO];
        if clave.len() > R::BLOQUE {
            let mut r = R::nuevo();
            r.agregar(clave);
            r.terminar_en(&mut k);
        } else {
            k[..clave.len()].copy_from_slice(clave);
        }
        let mut h = Hmac { interior: R::nuevo(), exterior: R::nuevo() };
        for b in k.iter_mut() {
            *b ^= 0x36;
        }
        h.interior.agregar(&k[..R::BLOQUE]);
        for b in k.iter_mut() {
            *b ^= 0x36 ^ 0x5c;
        }
        h.exterior.agregar(&k[..R::BLOQUE]);
        crate::borrar(&mut k);
        h
    }

    pub fn agregar(&mut self, datos: &[u8]) {
        self.interior.agregar(datos);
    }

    /// Escribe la etiqueta en `salida`, de al menos `R::LARGO` bytes.
    pub fn terminar_en(mut self, salida: &mut [u8]) {
        let mut medio = [0u8; LARGO_MAXIMO];
        self.interior.terminar_en(&mut medio);
        self.exterior.agregar(&medio[..R::LARGO]);
        self.exterior.terminar_en(salida);
    }
}

/// El HMAC de `datos` con `clave` y el resumen `alg`.
pub fn hmac(alg: Algoritmo, clave: &[u8], datos: &[u8]) -> Vec<u8> {
    fn con<R: Resumen>(clave: &[u8], datos: &[u8]) -> Vec<u8> {
        let mut h = Hmac::<R>::nuevo(clave);
        h.agregar(datos);
        let mut salida = alloc::vec![0u8; R::LARGO];
        h.terminar_en(&mut salida);
        salida
    }
    match alg {
        Algoritmo::Sha1 => con::<Sha1>(clave, datos),
        Algoritmo::Sha256 => con::<Sha256>(clave, datos),
        Algoritmo::Sha512 => con::<Sha512>(clave, datos),
    }
}
