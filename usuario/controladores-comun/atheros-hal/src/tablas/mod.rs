//! Tablas iniciales en su forma compacta (la escribe `extraer-tablas.py`).

pub mod ar9002;
pub mod ar9003;
pub mod dominios;
pub mod dominios;

/// Una tabla `{registro, valor por modo…}`.
#[derive(Clone, Copy, Debug)]
pub struct Tabla {
    datos: &'static [u8],
    desde: usize,
    filas: usize,
    columnas: usize,
}

/// Una fila: el registro y sus valores (uno, o dos, o cuatro según el modo).
#[derive(Clone, Copy, Debug)]
pub struct Fila {
    pub reg: u32,
    v: [u32; 4],
}

impl Fila {
    /// La columna `n` de la tabla original (1 es la primera de valores).
    pub fn col(&self, n: usize) -> u32 {
        self.v[n.saturating_sub(1).min(3)]
    }
}

impl Tabla {
    pub const VACIA: Tabla = Tabla { datos: &[], desde: 0, filas: 0, columnas: 2 };

    pub const fn nueva(datos: &'static [u8], desde: usize, filas: usize, columnas: usize) -> Tabla {
        Tabla { datos, desde, filas, columnas }
    }

    pub fn filas(&self) -> usize {
        self.filas
    }

    pub fn columnas(&self) -> usize {
        self.columnas
    }

    pub fn vacia(&self) -> bool {
        self.filas == 0
    }

    pub fn recorrer(&self) -> Filas {
        Filas { datos: self.datos.get(self.desde..).unwrap_or(&[]), quedan: self.filas, columnas: self.columnas }
    }

    /// El valor de la fila `n`, columna `col`, y su registro.
    pub fn fila(&self, n: usize) -> Option<Fila> {
        self.recorrer().nth(n)
    }
}

pub struct Filas {
    datos: &'static [u8],
    quedan: usize,
    columnas: usize,
}

impl Filas {
    fn tomar<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (a, resto) = self.datos.split_first_chunk::<N>()?;
        self.datos = resto;
        Some(*a)
    }
}

impl Iterator for Filas {
    type Item = Fila;

    fn next(&mut self) -> Option<Fila> {
        if self.quedan == 0 {
            return None;
        }
        self.quedan -= 1;
        let reg = u32::from(u16::from_le_bytes(self.tomar()?)) * 4;
        let mut v = [0u32; 4];
        if self.columnas > 2 {
            let [mascara] = self.tomar::<1>()?;
            let valores = (self.columnas - 1).min(4);
            for i in 0..valores {
                v[i] = if i > 0 && mascara & (1 << (i - 1)) != 0 { v[i - 1] } else { u32::from_le_bytes(self.tomar()?) };
            }
        } else {
            v[0] = u32::from_le_bytes(self.tomar()?);
        }
        Some(Fila { reg, v })
    }
}
