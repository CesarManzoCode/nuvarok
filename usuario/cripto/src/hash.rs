//! El resumen elegido en el momento por los formatos que lo traen en cada
//! mensaje (firmas, certificados, TLS), por partes y con HMAC.

use alloc::vec;
use alloc::vec::Vec;

use crate::hmac::Hmac;
use crate::resumen::Resumen;
use crate::sha1::Sha1;
use crate::sha256::{Sha224, Sha256};
use crate::sha512::{Sha384, Sha512};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hash {
    /// Roto frente a colisiones: solo donde quien llama lo admite a sabiendas.
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
}

/// Un resumen a medio calcular.
#[derive(Clone)]
pub enum Resumidor {
    Sha1(Sha1),
    Sha224(Sha224),
    Sha256(Sha256),
    Sha384(Sha384),
    Sha512(Sha512),
}

fn terminar<R: Resumen>(r: R) -> Vec<u8> {
    let mut salida = vec![0u8; R::LARGO];
    r.terminar_en(&mut salida);
    salida
}

fn con_hmac<R: Resumen>(clave: &[u8], partes: &[&[u8]]) -> Vec<u8> {
    let mut h = Hmac::<R>::nuevo(clave);
    for p in partes {
        h.agregar(p);
    }
    let mut salida = vec![0u8; R::LARGO];
    h.terminar_en(&mut salida);
    salida
}

impl Hash {
    pub fn largo(self) -> usize {
        match self {
            Hash::Sha1 => Sha1::LARGO,
            Hash::Sha224 => Sha224::LARGO,
            Hash::Sha256 => Sha256::LARGO,
            Hash::Sha384 => Sha384::LARGO,
            Hash::Sha512 => Sha512::LARGO,
        }
    }

    pub fn resumidor(self) -> Resumidor {
        match self {
            Hash::Sha1 => Resumidor::Sha1(Sha1::nuevo()),
            Hash::Sha224 => Resumidor::Sha224(Sha224::nuevo()),
            Hash::Sha256 => Resumidor::Sha256(Sha256::nuevo()),
            Hash::Sha384 => Resumidor::Sha384(Sha384::nuevo()),
            Hash::Sha512 => Resumidor::Sha512(Sha512::nuevo()),
        }
    }

    /// El resumen de la unión de las `partes`.
    pub fn resumir(self, partes: &[&[u8]]) -> Vec<u8> {
        let mut r = self.resumidor();
        for p in partes {
            r.agregar(p);
        }
        r.terminar()
    }

    /// El HMAC de la unión de las `partes`.
    pub fn hmac(self, clave: &[u8], partes: &[&[u8]]) -> Vec<u8> {
        match self {
            Hash::Sha1 => con_hmac::<Sha1>(clave, partes),
            Hash::Sha224 => con_hmac::<Sha224>(clave, partes),
            Hash::Sha256 => con_hmac::<Sha256>(clave, partes),
            Hash::Sha384 => con_hmac::<Sha384>(clave, partes),
            Hash::Sha512 => con_hmac::<Sha512>(clave, partes),
        }
    }
}

impl Resumidor {
    pub fn agregar(&mut self, datos: &[u8]) {
        match self {
            Resumidor::Sha1(r) => r.agregar(datos),
            Resumidor::Sha224(r) => r.agregar(datos),
            Resumidor::Sha256(r) => r.agregar(datos),
            Resumidor::Sha384(r) => r.agregar(datos),
            Resumidor::Sha512(r) => r.agregar(datos),
        }
    }

    pub fn terminar(self) -> Vec<u8> {
        match self {
            Resumidor::Sha1(r) => terminar(r),
            Resumidor::Sha224(r) => terminar(r),
            Resumidor::Sha256(r) => terminar(r),
            Resumidor::Sha384(r) => terminar(r),
            Resumidor::Sha512(r) => terminar(r),
        }
    }
}
