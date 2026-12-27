//! La comparación de huellas en el equipo (Match-on-Host), propia de Nuvarok:
//! armado de la imagen de los lectores de deslizamiento (`armado`), extracción
//! de minucias (`imagen`, `minucias`) y comparación (`comparar`).
//!
//! Todo es aritmética entera: los ángulos van en 256 partes de la vuelta.
//!
//! **Lo que promete**: dos tomas del mismo dedo con suficientes minucias en común
//! dan una puntuación alta aunque el dedo esté corrido o girado hasta unos 45°.
//! No corrige la deformación de la piel más allá de la tolerancia de cada
//! minucia, y los umbrales están sin medir contra una base de huellas reales.

#![no_std]

extern crate alloc;

pub mod angulo;
pub mod armado;
pub mod comparar;
pub mod imagen;
pub mod minucias;

use alloc::vec::Vec;

pub use imagen::Imagen;
pub use minucias::{Minucia, Tipo};

/// Con menos minucias una toma no sirve para guardar ni para comparar.
pub const MINIMO_MINUCIAS: usize = 12;
/// Las tomas que puede juntar la plantilla de un dedo.
pub const MAX_TOMAS: usize = 16;

/// Por qué no sirvió una toma.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Defecto {
    /// Casi no hay dedo en la imagen.
    SinDedo,
    /// Demasiado chica o sin crestas claras.
    PocasMinucias(usize),
}

/// Las minucias de una toma.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Toma {
    pub minucias: Vec<Minucia>,
}

/// Lo que se guarda de un dedo: varias tomas.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dedo {
    pub tomas: Vec<Toma>,
}

/// Las minucias de una imagen.
pub fn extraer(imagen: &Imagen) -> Result<Toma, Defecto> {
    let procesada = imagen::procesar(imagen).ok_or(Defecto::SinDedo)?;
    let minucias = minucias::buscar(&procesada);
    if minucias.len() < MINIMO_MINUCIAS {
        return Err(Defecto::PocasMinucias(minucias.len()));
    }
    Ok(Toma { minucias })
}

impl Dedo {
    /// La mayor puntuación (0 a 1000) de la toma contra las guardadas.
    pub fn puntuar(&self, toma: &Toma) -> u32 {
        self.tomas.iter().map(|g| comparar::puntuar(&g.minucias, &toma.minucias)).max().unwrap_or(0)
    }

    pub fn coincide(&self, toma: &Toma) -> bool {
        self.puntuar(toma) >= comparar::UMBRAL
    }

    /// Forma guardada: versión, cantidad de tomas y, por toma, sus minucias de
    /// 6 bytes (x, y, ángulo, tipo).
    pub fn serializar(&self) -> Vec<u8> {
        let mut v = Vec::new();
        v.push(1);
        v.push(self.tomas.len().min(MAX_TOMAS) as u8);
        for t in self.tomas.iter().take(MAX_TOMAS) {
            let n = t.minucias.len().min(minucias::MAXIMO);
            v.extend_from_slice(&(n as u16).to_le_bytes());
            for m in &t.minucias[..n] {
                v.extend_from_slice(&m.x.to_le_bytes());
                v.extend_from_slice(&m.y.to_le_bytes());
                v.push(m.angulo);
                v.push(match m.tipo {
                    Tipo::Fin => 1,
                    Tipo::Bifurcacion => 2,
                });
            }
        }
        v
    }

    /// `None` si los bytes no son una plantilla entera.
    pub fn leer(datos: &[u8]) -> Option<Dedo> {
        let (&version, resto) = datos.split_first()?;
        let (&tomas, mut resto) = resto.split_first()?;
        if version != 1 || usize::from(tomas) > MAX_TOMAS {
            return None;
        }
        let mut dedo = Dedo::default();
        for _ in 0..tomas {
            let (n, sigue) = resto.split_first_chunk::<2>()?;
            let n = usize::from(u16::from_le_bytes(*n));
            if n > minucias::MAXIMO {
                return None;
            }
            let (cuerpo, sigue) = sigue.split_at_checked(n * 6)?;
            resto = sigue;
            let mut t = Toma::default();
            for &[x0, x1, y0, y1, angulo, tipo] in cuerpo.as_chunks::<6>().0 {
                let tipo = match tipo {
                    1 => Tipo::Fin,
                    2 => Tipo::Bifurcacion,
                    _ => return None,
                };
                t.minucias.push(Minucia { x: u16::from_le_bytes([x0, x1]), y: u16::from_le_bytes([y0, y1]), angulo, tipo });
            }
            dedo.tomas.push(t);
        }
        resto.is_empty().then_some(dedo)
    }
}
