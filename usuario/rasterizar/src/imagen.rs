//! Una imagen ya descomprimida: gris o RGB, con su transparencia aparte.

use alloc::string::String;
use alloc::vec::Vec;

use crate::lienzo::Muestras;

/// Lo más que mide una imagen.
pub const MAX_PIXELES: usize = 100_000_000;

pub struct Imagen {
    pub ancho: u32,
    pub alto: u32,
    /// 1 (gris) o 3 (RGB).
    pub canales: u8,
    pub datos: Vec<u8>,
    pub alfa: Option<Vec<u8>>,
}

/// Un búfer de ceros, o el porqué no.
pub fn reservar(n: usize) -> Result<Vec<u8>, String> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| alloc::format!("sin memoria para una imagen de {} bytes", n))?;
    v.resize(n, 0);
    Ok(v)
}

/// El número de píxeles de unas medidas que se admiten.
pub fn pixeles(ancho: u32, alto: u32) -> Result<usize, String> {
    (ancho as usize)
        .checked_mul(alto as usize)
        .filter(|&n| n > 0 && n <= MAX_PIXELES)
        .ok_or_else(|| alloc::format!("una imagen de {}×{} píxeles no se puede dibujar", ancho, alto))
}

impl Imagen {
    pub fn nueva(ancho: u32, alto: u32, canales: u8) -> Result<Imagen, String> {
        let n = pixeles(ancho, alto)?;
        Ok(Imagen { ancho, alto, canales, datos: reservar(n * usize::from(canales))?, alfa: None })
    }
}

impl Muestras for Imagen {
    fn ancho(&self) -> u32 {
        self.ancho
    }

    fn alto(&self) -> u32 {
        self.alto
    }

    fn muestra(&self, x: u32, y: u32) -> [u8; 4] {
        let i = y as usize * self.ancho as usize + x as usize;
        let a = self.alfa.as_ref().map_or(255, |a| a.get(i).copied().unwrap_or(255));
        if self.canales == 1 {
            let g = self.datos.get(i).copied().unwrap_or(255);
            [g, g, g, a]
        } else {
            match self.datos.get(i * 3..i * 3 + 3) {
                Some(p) => [p[0], p[1], p[2], a],
                None => [255, 255, 255, a],
            }
        }
    }
}
