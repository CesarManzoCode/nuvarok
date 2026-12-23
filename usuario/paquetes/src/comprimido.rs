//! Abre un flujo según sus primeros bytes: zstd, xz, gzip o sin comprimir.

use alloc::boxed::Box;

use crate::fuente::Fuente;
use crate::gzip::Gzip;
use crate::xz::Xz;
use crate::zstd::Zstd;
use crate::{Error, Leer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formato {
    Zstd,
    Xz,
    Gzip,
    Ninguno,
}

/// El formato de un flujo que empieza por `inicio` (bastan 6 bytes).
pub fn formato(inicio: &[u8]) -> Formato {
    match inicio {
        [0x28, 0xb5, 0x2f, 0xfd, ..] | [0x50..=0x5f, 0x2a, 0x4d, 0x18, ..] => Formato::Zstd,
        [0xfd, b'7', b'z', b'X', b'Z', 0, ..] => Formato::Xz,
        [0x1f, 0x8b, ..] => Formato::Gzip,
        _ => Formato::Ninguno,
    }
}

struct Devuelto<L> {
    inicio: [u8; 6],
    hay: usize,
    dado: usize,
    resto: Fuente<L>,
}

impl<L: Leer> Leer for Devuelto<L> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error> {
        if self.dado < self.hay {
            let n = destino.len().min(self.hay - self.dado);
            destino[..n].copy_from_slice(&self.inicio[self.dado..self.dado + n]);
            self.dado += n;
            return Ok(n);
        }
        self.resto.leer(destino)
    }
}

/// El contenido de `origen`, descomprimido si lo está.
pub fn abrir<'a, L: Leer + 'a>(origen: L) -> Result<Box<dyn Leer + 'a>, Error> {
    let mut resto = Fuente::nueva(origen);
    let mut inicio = [0u8; 6];
    let mut hay = 0;
    while hay < inicio.len() {
        let Some(b) = resto.byte()? else { break };
        inicio[hay] = b;
        hay += 1;
    }
    let formato = formato(&inicio[..hay]);
    let d = Devuelto { inicio, hay, dado: 0, resto };
    Ok(match formato {
        Formato::Zstd => Box::new(Zstd::nuevo(d)),
        Formato::Xz => Box::new(Xz::nuevo(d)),
        Formato::Gzip => Box::new(Gzip::nuevo(d)),
        Formato::Ninguno => Box::new(d),
    })
}
