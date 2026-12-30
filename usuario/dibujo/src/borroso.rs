//! Desenfoque con tamaño y pasadas, y sobre él contraste, brillo, viveza,
//! oscurecido de la viveza y ruido. Reusa sus búferes.

use alloc::vec::Vec;

use crate::Rect;
use crate::efectos::caja;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cristal {
    /// Radio en píxeles.
    pub tamano: i32,
    pub pasadas: u32,
    /// Grano, 0 a 100 niveles.
    pub ruido: u32,
    /// En centésimas: 100 deja igual.
    pub contraste: u32,
    pub brillo: u32,
    /// Saturación que se suma a los colores apagados, en centésimas.
    pub viveza: u32,
    /// Cuánto oscurece lo que la viveza avivó, 0 a 100.
    pub oscurecer: u32,
}

impl Default for Cristal {
    fn default() -> Cristal {
        Cristal { tamano: 8, pasadas: 3, ruido: 0, contraste: 100, brillo: 100, viveza: 0, oscurecer: 0 }
    }
}

#[derive(Default)]
pub struct Cristalero {
    chico: Vec<u32>,
    aux: Vec<u32>,
    listo: Vec<u32>,
}

impl Cristalero {
    /// La zona desenfocada, de `zona.ancho`×`zona.alto`, de una imagen de
    /// `paso` píxeles por renglón. `None` si la zona no cabe en ella.
    pub fn aplicar(&mut self, origen: &[u32], paso: usize, zona: Rect, c: &Cristal) -> Option<&[u32]> {
        if zona.vacio() || zona.x < 0 || zona.y < 0 || zona.derecha() as usize > paso {
            return None;
        }
        let (ancho, alto) = (zona.ancho as usize, zona.alto as usize);
        let (x0, y0) = (zona.x as usize, zona.y as usize);
        if origen.len() < (y0 + alto - 1) * paso + x0 + ancho {
            return None;
        }
        let tamano = c.tamano.clamp(0, 256) as usize;
        let f: usize = match tamano {
            0..=3 => 1,
            4..=9 => 2,
            _ => 4,
        };
        let (cw, ch) = (ancho.div_ceil(f), alto.div_ceil(f));
        self.chico.clear();
        self.chico.resize(cw * ch, 0);
        for cy in 0..ch {
            for cx in 0..cw {
                let (mut rb, mut g, mut n) = (0u32, 0u32, 0u32);
                for y in cy * f..alto.min((cy + 1) * f) {
                    let fila = (y0 + y) * paso + x0;
                    for p in &origen[fila + cx * f..fila + ancho.min((cx + 1) * f)] {
                        rb += p & 0x00ff_00ff;
                        g += p >> 8 & 0xff;
                        n += 1;
                    }
                }
                self.chico[cy * cw + cx] = 0xff00_0000 | ((rb >> 16) / n) << 16 | (g / n) << 8 | ((rb & 0xffff) / n);
            }
        }
        if tamano > 0 {
            caja(&mut self.chico, cw, ch, (tamano / f).max(1), c.pasadas.clamp(1, 8), &mut self.aux);
        }
        self.listo.clear();
        self.listo.resize(ancho * alto, 0);
        // Posición en el chico (Q8) del centro de cada píxel grande.
        let situar = |v: usize, n: usize| {
            let p = ((2 * v + 1) * 128 / f).saturating_sub(128).min((n - 1) * 256);
            (p / 256, (p / 256 + 1).min(n - 1), (p % 256) as u32)
        };
        let entre = |a: u32, b: u32, t: u32| {
            let rb = ((a & 0x00ff_00ff) * (256 - t) + (b & 0x00ff_00ff) * t) >> 8 & 0x00ff_00ff;
            let g = ((a & 0x0000_ff00) * (256 - t) + (b & 0x0000_ff00) * t) >> 8 & 0x0000_ff00;
            0xff00_0000 | rb | g
        };
        for y in 0..alto {
            let (a, b, t) = situar(y, ch);
            for x in 0..ancho {
                let (i, j, u) = situar(x, cw);
                let arriba = entre(self.chico[a * cw + i], self.chico[a * cw + j], u);
                let abajo = entre(self.chico[b * cw + i], self.chico[b * cw + j], u);
                self.listo[y * ancho + x] = entre(arriba, abajo, t);
            }
        }
        ajustar(&mut self.listo, ancho, c);
        Some(&self.listo)
    }
}

/// Contraste, brillo, viveza y ruido sobre la imagen ya desenfocada.
fn ajustar(pixeles: &mut [u32], ancho: usize, c: &Cristal) {
    let (contraste, brillo) = (c.contraste.min(1000) as i32, c.brillo.min(1000) as i32);
    let (viveza, oscurecer) = (c.viveza.min(1000) as i32, c.oscurecer.min(100) as i32);
    let ruido = c.ruido.min(100) as i32;
    if contraste == 100 && brillo == 100 && viveza == 0 && ruido == 0 {
        return;
    }
    for (i, p) in pixeles.iter_mut().enumerate() {
        let mut v = [(*p >> 16 & 0xff) as i32, (*p >> 8 & 0xff) as i32, (*p & 0xff) as i32];
        v = v.map(|x| ((((x - 128) * contraste / 100 + 128) * brillo) / 100).clamp(0, 255));
        if viveza != 0 {
            let luz = (v[0] * 54 + v[1] * 183 + v[2] * 19) >> 8;
            let saturado = v.into_iter().max().unwrap_or(0) - v.into_iter().min().unwrap_or(0);
            let suma = viveza * (255 - saturado) / 255;
            v = v.map(|x| luz + (x - luz) * (100 + suma) / 100 - luz * oscurecer * suma.min(100) / 10_000);
        }
        if ruido != 0 {
            // El mismo grano en el mismo sitio: no titila al repintar.
            let (x, y) = ((i % ancho) as u32, (i / ancho) as u32);
            let h = (x.wrapping_mul(0x9e37_79b1) ^ y.wrapping_mul(0x85eb_ca77)).wrapping_mul(0xc2b2_ae3d);
            let grano = (h >> 16) as i32 % (2 * ruido + 1) - ruido;
            v = v.map(|x| x + grano);
        }
        let [r, g, b] = v.map(|x| x.clamp(0, 255) as u32);
        *p = 0xff00_0000 | r << 16 | g << 8 | b;
    }
}
