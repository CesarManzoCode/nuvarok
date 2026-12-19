//! Búfer de texto de tamaño fijo, sin memoria dinámica.
//!
//! Lo usa el camino de fallos, que no puede pedir memoria al montón: el texto
//! que no cabe se recorta en un límite de carácter y nunca da error.

use core::fmt;

/// Texto UTF-8 de hasta `N` bytes.
pub struct Buf<const N: usize> {
    bytes: [u8; N],
    largo: usize,
}

impl<const N: usize> Buf<N> {
    /// Búfer vacío.
    pub const fn nuevo() -> Buf<N> {
        Buf { bytes: [0; N], largo: 0 }
    }

    /// El texto guardado.
    pub fn texto(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.largo]).unwrap_or("")
    }

    /// Cantidad de bytes guardados.
    pub fn largo(&self) -> usize {
        self.largo
    }

    /// Deja el búfer vacío.
    pub fn limpiar(&mut self) {
        self.largo = 0;
    }
}

impl<const N: usize> fmt::Write for Buf<N> {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        let disponible = N - self.largo;
        let mut cuantos = texto.len().min(disponible);
        while !texto.is_char_boundary(cuantos) {
            cuantos -= 1;
        }
        self.bytes[self.largo..self.largo + cuantos].copy_from_slice(&texto.as_bytes()[..cuantos]);
        self.largo += cuantos;
        Ok(())
    }
}
