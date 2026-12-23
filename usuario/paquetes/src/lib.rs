//! Lo que hace falta para traer una distribución sin fiarse de la red: firmas
//! OpenPGP, TLS con certificados X.509, los descompresores y los archivadores,
//! todo en flujo. Aquí no se instala nada ni se toca el sistema: los bytes
//! entran por `Leer` o `Transporte`, que implementa quien llama.
//! Declaración: `docs/declaraciones/paquetes.md`.
//!
//! - `openpgp`: llaveros, firmas sueltas y mensajes firmados en claro.
//! - `tls` (1.3 y 1.2) con `x509` (cadenas contra las raíces que se den).
//! - `zstd`, `xz`, `gzip`; `comprimido` elige por los primeros bytes.
//! - `tar`, `ar`, `cpio`, con `entrada` y `rutas` (nada sale de la raíz).
//!
//! Todo lo que llega es hostil: ningún tamaño declarado reserva memoria sin
//! tope ni saca un índice de rango.

#![no_std]

extern crate alloc;

pub mod ar;
mod base64;
pub mod comprimido;
pub mod cpio;
pub mod entrada;
mod fuente;
pub mod gzip;
pub mod openpgp;
pub mod rutas;
pub mod tar;
pub mod tls;
pub mod x509;
pub mod xz;
pub mod zstd;

use alloc::boxed::Box;
use alloc::vec::Vec;

/// Por qué no se pudo seguir con un flujo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Los bytes no son lo que dicen ser.
    Datos(&'static str),
    /// Se acabó antes de tiempo.
    Cortado,
    /// Pide más de lo que se admite.
    Limite(&'static str),
    Memoria,
    /// El código que devolvió quien entrega los bytes.
    Entrada(i64),
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Datos(que) => f.write_str(que),
            Error::Cortado => f.write_str("los datos se acaban antes de tiempo"),
            Error::Limite(que) => write!(f, "pasa del límite: {que}"),
            Error::Memoria => f.write_str("no hay memoria suficiente"),
            Error::Entrada(c) => write!(f, "falló la lectura de la fuente (código {c})"),
        }
    }
}

/// Algo de donde salen bytes en orden. `Ok(0)` con `destino` no vacío es el fin.
pub trait Leer {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error>;

    /// Llena `destino` entero.
    fn leer_exacto(&mut self, mut destino: &mut [u8]) -> Result<(), Error> {
        while !destino.is_empty() {
            let n = self.leer(destino)?;
            if n == 0 {
                return Err(Error::Cortado);
            }
            destino = destino.get_mut(n..).ok_or(Error::Datos("la fuente dice haber leído de más"))?;
        }
        Ok(())
    }

    /// Todo lo que queda, si no pasa de `tope` bytes.
    fn leer_todo(&mut self, tope: usize) -> Result<Vec<u8>, Error> {
        let mut salida = Vec::new();
        let mut trozo = [0u8; 4096];
        loop {
            let n = self.leer(&mut trozo)?;
            if n == 0 {
                return Ok(salida);
            }
            let trozo = trozo.get(..n).ok_or(Error::Datos("la fuente dice haber leído de más"))?;
            if trozo.len() > tope - salida.len() {
                return Err(Error::Limite("los datos son demasiado largos"));
            }
            salida.try_reserve(trozo.len()).map_err(|_| Error::Memoria)?;
            salida.extend_from_slice(trozo);
        }
    }
}

impl Leer for &[u8] {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error> {
        let n = destino.len().min(self.len());
        let (a, b) = self.split_at(n);
        destino[..n].copy_from_slice(a);
        *self = b;
        Ok(n)
    }
}

impl<L: Leer + ?Sized> Leer for &mut L {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error> {
        (**self).leer(destino)
    }
}

impl<L: Leer + ?Sized> Leer for Box<L> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error> {
        (**self).leer(destino)
    }
}

/// Una conexión por la que se habla: lo que `tls` necesita de la red. `leer`
/// devuelve `Ok(0)` cuando el otro lado cerró; el error es un código de quien
/// la implementa.
pub trait Transporte {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, i64>;
    /// Puede escribir menos de lo pedido.
    fn escribir(&mut self, datos: &[u8]) -> Result<usize, i64>;
}

impl<T: Transporte + ?Sized> Transporte for &mut T {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, i64> {
        (**self).leer(destino)
    }

    fn escribir(&mut self, datos: &[u8]) -> Result<usize, i64> {
        (**self).escribir(datos)
    }
}
