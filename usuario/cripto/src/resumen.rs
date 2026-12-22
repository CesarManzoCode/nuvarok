//! La forma común de las funciones resumen de bloques: HMAC, PBKDF2 y el
//! formato de disco cifrado trabajan con cualquiera de ellas.

use alloc::vec;
use alloc::vec::Vec;

use crate::sha1::Sha1;
use crate::sha256::Sha256;
use crate::sha512::Sha512;

/// El resumen más largo de los que hay.
pub const LARGO_MAXIMO: usize = 64;
/// El bloque de entrada más grande.
pub const BLOQUE_MAXIMO: usize = 128;

/// Una función resumen incremental.
pub trait Resumen: Clone {
    /// Bytes del resumen.
    const LARGO: usize;
    /// Bytes de un bloque de entrada.
    const BLOQUE: usize;
    fn nuevo() -> Self;
    fn agregar(&mut self, datos: &[u8]);
    /// Escribe el resumen en `salida`, de al menos `LARGO` bytes.
    fn terminar_en(self, salida: &mut [u8]);
}

/// Un resumen elegido en el momento, por nombre (los formatos en disco guardan
/// el nombre).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algoritmo {
    Sha1,
    Sha256,
    Sha512,
}

impl Algoritmo {
    pub fn desde_nombre(nombre: &str) -> Option<Algoritmo> {
        match nombre {
            "sha1" => Some(Algoritmo::Sha1),
            "sha256" => Some(Algoritmo::Sha256),
            "sha512" => Some(Algoritmo::Sha512),
            _ => None,
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Algoritmo::Sha1 => "sha1",
            Algoritmo::Sha256 => "sha256",
            Algoritmo::Sha512 => "sha512",
        }
    }

    pub fn largo(self) -> usize {
        match self {
            Algoritmo::Sha1 => Sha1::LARGO,
            Algoritmo::Sha256 => Sha256::LARGO,
            Algoritmo::Sha512 => Sha512::LARGO,
        }
    }

    /// El resumen de la unión de las `partes`.
    pub fn resumir(self, partes: &[&[u8]]) -> Vec<u8> {
        fn con<R: Resumen>(partes: &[&[u8]]) -> Vec<u8> {
            let mut r = R::nuevo();
            for p in partes {
                r.agregar(p);
            }
            let mut salida = vec![0u8; R::LARGO];
            r.terminar_en(&mut salida);
            salida
        }
        match self {
            Algoritmo::Sha1 => con::<Sha1>(partes),
            Algoritmo::Sha256 => con::<Sha256>(partes),
            Algoritmo::Sha512 => con::<Sha512>(partes),
        }
    }
}

/// Acumula bytes y entrega bloques enteros a `comprimir`; la parte común de
/// las tres funciones SHA (Merkle–Damgård).
#[derive(Clone)]
pub(crate) struct Acumulador<const B: usize> {
    bufer: [u8; B],
    ocupado: usize,
    total: u64,
}

impl<const B: usize> Acumulador<B> {
    pub(crate) fn nuevo() -> Acumulador<B> {
        Acumulador { bufer: [0; B], ocupado: 0, total: 0 }
    }

    pub(crate) fn agregar(&mut self, mut datos: &[u8], mut comprimir: impl FnMut(&[u8; B])) {
        self.total = self.total.wrapping_add(datos.len() as u64);
        if self.ocupado > 0 {
            let n = (B - self.ocupado).min(datos.len());
            self.bufer[self.ocupado..self.ocupado + n].copy_from_slice(&datos[..n]);
            self.ocupado += n;
            datos = &datos[n..];
            if self.ocupado < B {
                return;
            }
            comprimir(&self.bufer);
            self.ocupado = 0;
        }
        let (bloques, resto) = datos.as_chunks::<B>();
        for b in bloques {
            comprimir(b);
        }
        self.bufer[..resto.len()].copy_from_slice(resto);
        self.ocupado = resto.len();
    }

    /// El relleno final: un bit en 1, ceros y el largo en bits en los últimos
    /// `campo` bytes (8 o 16).
    pub(crate) fn terminar(mut self, campo: usize, mut comprimir: impl FnMut(&[u8; B])) {
        let bits = (u128::from(self.total) * 8).to_be_bytes();
        self.bufer[self.ocupado] = 0x80;
        self.bufer[self.ocupado + 1..].fill(0);
        if self.ocupado + 1 + campo > B {
            comprimir(&self.bufer);
            self.bufer.fill(0);
        }
        self.bufer[B - campo..].copy_from_slice(&bits[16 - campo..]);
        comprimir(&self.bufer);
    }
}
