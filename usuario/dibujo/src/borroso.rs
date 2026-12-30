//! Desenfoque con tamaño y pasadas, y sobre él contraste, brillo, viveza,
//! oscurecido de la viveza y ruido. Lo desenfocado se guarda reducido, que es
//! como se calcula, y se amplía al pintarlo.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::Rect;
use crate::cuadrilla::por_tiras;
use crate::efectos::caja;
use crate::sse::{ampliar_cuatro, entre_renglones, granear};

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

impl Cristal {
    /// Cuánto se reduce cada lado antes de desenfocar.
    pub fn reduccion(&self) -> usize {
        match self.tamano {
            ..=3 => 1,
            4..=9 => 2,
            _ => 4,
        }
    }
}

/// Lado del grano, que se repite.
const GRANO: usize = 128;

/// Lo que el ruido suma y resta en cada punto.
struct Grano {
    ruido: u32,
    mas: Vec<u32>,
    menos: Vec<u32>,
}

impl Grano {
    fn nuevo(ruido: u32) -> Grano {
        let r = ruido.min(100) as i32;
        let (mut mas, mut menos) = (Vec::with_capacity(GRANO * GRANO), Vec::with_capacity(GRANO * GRANO));
        for i in 0..(GRANO * GRANO) as u32 {
            // El mismo grano en el mismo sitio: no titila al repintar.
            let (x, y) = (i % GRANO as u32, i / GRANO as u32);
            let h = (x.wrapping_mul(0x9e37_79b1) ^ y.wrapping_mul(0x85eb_ca77)).wrapping_mul(0xc2b2_ae3d);
            let v = (h >> 16) as i32 % (2 * r + 1) - r;
            mas.push(v.max(0) as u32 * 0x0001_0101);
            menos.push((-v).max(0) as u32 * 0x0001_0101);
        }
        Grano { ruido, mas, menos }
    }
}

/// Una zona desenfocada, reducida.
#[derive(Clone, Default)]
pub struct Difusa {
    /// La esquina, en puntos de la pantalla: múltiplo de la reducción.
    pub x: i32,
    pub y: i32,
    pub reduccion: usize,
    /// En puntos reducidos.
    pub ancho: usize,
    pub alto: usize,
    pub pixeles: Vec<u32>,
    grano: Option<Arc<Grano>>,
}

/// Los que se amplían de una vez.
const TRAMO: usize = 256;

impl Difusa {
    pub fn vacia(&self) -> bool {
        self.pixeles.is_empty()
    }

    /// `r` agrandado a la cuadrícula de la reducción, sin salirse de `todo`.
    pub fn cuadrada(r: Rect, reduccion: usize, todo: Rect) -> Rect {
        let f = reduccion.max(1) as i32;
        let r = r.cruzar(&todo);
        let (x, y) = (r.x / f * f, r.y / f * f);
        let (dx, ay) = ((r.derecha() + f - 1) / f * f, (r.abajo() + f - 1) / f * f);
        Rect::nuevo(x, y, dx - x, ay - y).cruzar(&todo)
    }

    /// Prepara el sitio para `zona`, que ya está en la cuadrícula.
    fn situar(&mut self, zona: Rect, reduccion: usize) {
        (self.x, self.y, self.reduccion) = (zona.x, zona.y, reduccion);
        (self.ancho, self.alto) = ((zona.ancho as usize).div_ceil(reduccion), (zona.alto as usize).div_ceil(reduccion));
        self.pixeles.resize(self.ancho * self.alto, 0);
    }

    /// Deja aquí `zona` de `otra`, que tiene que contenerla.
    pub fn recorte_de(&mut self, otra: &Difusa, zona: Rect) {
        self.situar(zona, otra.reduccion);
        self.grano.clone_from(&otra.grano);
        let f = otra.reduccion as i32;
        let (x, y) = (((zona.x - otra.x) / f) as usize, ((zona.y - otra.y) / f) as usize);
        for (k, fila) in self.pixeles.chunks_exact_mut(self.ancho.max(1)).enumerate() {
            let i = (y + k) * otra.ancho + x;
            fila.copy_from_slice(&otra.pixeles[i..i + fila.len()]);
        }
    }

    /// Los puntos de `sale`, que empieza en `(x, y)` de la pantalla, ampliados.
    /// Fuera de la zona repite la orilla.
    pub fn renglon(&self, sale: &mut [u32], x: i32, y: i32) {
        if self.pixeles.is_empty() {
            return sale.fill(0xff00_0000);
        }
        for (k, trozo) in sale.chunks_mut(TRAMO).enumerate() {
            self.tramo(trozo, x - self.x + (k * TRAMO) as i32, y - self.y);
            if let Some(g) = &self.grano {
                self.ensuciar(g, trozo, x + (k * TRAMO) as i32, y);
            }
        }
    }

    fn ensuciar(&self, g: &Grano, p: &mut [u32], x: i32, y: i32) {
        let fila = y.rem_euclid(GRANO as i32) as usize * GRANO;
        let mut col = x.rem_euclid(GRANO as i32) as usize;
        let mut resto = p;
        while !resto.is_empty() {
            let n = resto.len().min(GRANO - col);
            let (ya, sigue) = resto.split_at_mut(n);
            granear(ya, &g.mas[fila + col..fila + GRANO], &g.menos[fila + col..fila + GRANO]);
            (resto, col) = (sigue, 0);
        }
    }

    /// Como mucho `TRAMO` puntos, desde `(x, y)` de la zona.
    fn tramo(&self, sale: &mut [u32], x: i32, y: i32) {
        let f = self.reduccion as i32;
        // Dónde cae el centro de un punto entre los reducidos, en Q8.
        let situar = |v: i32| (2 * v + 1) * 128 / f - 128;
        let fila = |v: i32| {
            let i = v.clamp(0, self.alto as i32 - 1) as usize * self.ancho;
            &self.pixeles[i..i + self.ancho]
        };
        let v = situar(y.max(0)).max(0);
        let (arriba, abajo, t) = (fila(v >> 8), fila((v >> 8) + 1), (v & 0xff) as u32);
        // Los reducidos que hacen falta, con uno de más por cada lado.
        let primero = if f == 4 { (x - 2).div_euclid(4) } else { situar(x) >> 8 };
        let cuantos = (sale.len() as i32 / f + 4) as usize;
        let mut medio = [0u32; TRAMO + 4];
        let ultimo = self.ancho as i32 - 1;
        // La parte que no se sale va de una vez.
        let a = (-primero).clamp(0, cuantos as i32) as usize;
        let b = (ultimo + 1 - primero).clamp(a as i32, cuantos as i32) as usize;
        if b > a {
            let i = (primero + a as i32) as usize;
            entre_renglones(&mut medio[a..b], &arriba[i..i + b - a], &abajo[i..i + b - a], t);
        }
        let punta = |i: i32| {
            let i = i.clamp(0, ultimo) as usize;
            let mut uno = [0];
            entre_renglones(&mut uno, &arriba[i..=i], &abajo[i..=i], t);
            uno[0]
        };
        let (orilla_a, orilla_b) = (punta(0), punta(ultimo));
        medio[..a].fill(orilla_a);
        medio[b..cuantos].fill(orilla_b);
        if f == 4 {
            // Los grupos de cuatro empiezan dos puntos después de cada reducido.
            let salta = (x - 2 - primero * 4) as usize;
            let mut grandes = [0u32; TRAMO + 8];
            if salta == 0 && sale.len() % 4 == 0 {
                ampliar_cuatro(sale, &medio[..cuantos]);
            } else {
                let n = (salta + sale.len()).div_ceil(4) * 4;
                ampliar_cuatro(&mut grandes[..n], &medio[..cuantos]);
                sale.copy_from_slice(&grandes[salta..salta + sale.len()]);
            }
            return;
        }
        for (k, p) in sale.iter_mut().enumerate() {
            let u = situar(x + k as i32);
            let i = ((u >> 8) - primero) as usize;
            let t = (u & 0xff) as u32;
            let (c, d) = (medio[i], medio[i + 1]);
            let rb = ((c & 0x00ff_00ff) * (256 - t) + (d & 0x00ff_00ff) * t) >> 8 & 0x00ff_00ff;
            let g = ((c & 0x0000_ff00) * (256 - t) + (d & 0x0000_ff00) * t) >> 8 & 0x0000_ff00;
            *p = 0xff00_0000 | rb | g;
        }
    }
}

#[derive(Default)]
pub struct Cristalero {
    aux: Vec<u32>,
    listo: Vec<u32>,
    suelta: Difusa,
    grano: Option<Arc<Grano>>,
}

/// Renglones reducidos que se llevan de una vez.
const FILAS: usize = 12;

impl Cristalero {
    /// Reduce `zona`, que tiene que estar en la cuadrícula de la reducción y
    /// caber en `origen`, de `paso` píxeles por renglón.
    pub fn reducir(&mut self, origen: &[u32], paso: usize, zona: Rect, c: &Cristal, sale: &mut Difusa) -> bool {
        if zona.vacio() || zona.x < 0 || zona.y < 0 || zona.derecha() as usize > paso {
            return false;
        }
        let (ancho, alto) = (zona.ancho as usize, zona.alto as usize);
        let (x0, y0) = (zona.x as usize, zona.y as usize);
        if origen.len() < (y0 + alto - 1) * paso + x0 + ancho {
            return false;
        }
        let f = c.reduccion();
        sale.situar(zona, f);
        let (cw, enteros) = (sale.ancho, ancho / f);
        por_tiras(&mut sale.pixeles, cw * FILAS, |tira, filas| {
            for (k, fila) in filas.chunks_exact_mut(cw).enumerate() {
                let cy = tira * FILAS + k;
                let renglon = |y: usize| {
                    let i = (y0 + y) * paso + x0;
                    &origen[i..i + ancho]
                };
                if f == 1 {
                    fila.iter_mut().zip(renglon(cy)).for_each(|(d, o)| *d = o | 0xff00_0000);
                    continue;
                }
                let (desde, hasta) = (cy * f, alto.min((cy + 1) * f));
                let completo = hasta - desde == f;
                let bits = if f == 4 { 4 } else { 2 };
                for (cx, d) in fila.iter_mut().enumerate() {
                    let columnas = cx * f..ancho.min((cx + 1) * f);
                    let (mut rb, mut g) = (0u32, 0u32);
                    for y in desde..hasta {
                        for p in &renglon(y)[columnas.clone()] {
                            rb += p & 0x00ff_00ff;
                            g += p >> 8 & 0xff;
                        }
                    }
                    *d = if completo && cx < enteros {
                        0xff00_0000 | rb >> bits & 0x00ff_00ff | (g >> bits) << 8
                    } else {
                        let n = ((hasta - desde) * columnas.len()) as u32;
                        0xff00_0000 | ((rb >> 16) / n) << 16 | (g / n) << 8 | ((rb & 0xffff) / n)
                    };
                }
            }
        });
        true
    }

    /// Desenfoca lo reducido y le pone lo demás del cristal.
    pub fn desenfocar(&mut self, d: &mut Difusa, c: &Cristal) {
        let tamano = c.tamano.clamp(0, 256) as usize;
        if tamano > 0 {
            caja(&mut d.pixeles, d.ancho, d.alto, (tamano / d.reduccion).max(1), c.pasadas.clamp(1, 8), &mut self.aux);
        }
        ajustar(&mut d.pixeles, d.ancho, c);
        if c.ruido == 0 {
            d.grano = None;
        } else {
            if self.grano.as_ref().is_none_or(|g| g.ruido != c.ruido) {
                self.grano = Some(Arc::new(Grano::nuevo(c.ruido)));
            }
            d.grano.clone_from(&self.grano);
        }
    }

    /// La zona desenfocada, de `zona.ancho`×`zona.alto`, de una imagen de
    /// `paso` píxeles por renglón. `None` si la zona no cabe en ella.
    pub fn aplicar(&mut self, origen: &[u32], paso: usize, zona: Rect, c: &Cristal) -> Option<&[u32]> {
        let mut d = core::mem::take(&mut self.suelta);
        let hecho = self.reducir(origen, paso, zona, c, &mut d);
        if hecho {
            self.desenfocar(&mut d, c);
            let ancho = zona.ancho as usize;
            self.listo.resize(ancho * zona.alto as usize, 0);
            por_tiras(&mut self.listo, ancho * 32, |tira, filas| {
                for (k, fila) in filas.chunks_exact_mut(ancho).enumerate() {
                    d.renglon(fila, zona.x, zona.y + (tira * 32 + k) as i32);
                }
            });
        }
        self.suelta = d;
        hecho.then_some(&self.listo)
    }
}

/// Contraste, brillo y viveza sobre la imagen ya desenfocada.
fn ajustar(pixeles: &mut [u32], ancho: usize, c: &Cristal) {
    let (contraste, brillo) = (c.contraste.min(1000) as i32, c.brillo.min(1000) as i32);
    let (viveza, oscurecer) = (c.viveza.min(1000) as i32, c.oscurecer.min(100) as i32);
    if contraste == 100 && brillo == 100 && viveza == 0 {
        return;
    }
    let tabla: [i32; 256] =
        core::array::from_fn(|x| ((((x as i32 - 128) * contraste / 100 + 128) * brillo) / 100).clamp(0, 255));
    por_tiras(pixeles, ancho * FILAS, |_, filas| {
        for p in filas {
            let mut v = [16, 8, 0].map(|s| tabla[(*p >> s & 0xff) as usize]);
            if viveza != 0 {
                let luz = (v[0] * 54 + v[1] * 183 + v[2] * 19) >> 8;
                let saturado = v[0].max(v[1]).max(v[2]) - v[0].min(v[1]).min(v[2]);
                let suma = viveza * (255 - saturado) / 255;
                v = v.map(|x| luz + (x - luz) * (100 + suma) / 100 - luz * oscurecer * suma.min(100) / 10_000);
            }
            let [r, g, b] = v.map(|x| x.clamp(0, 255) as u32);
            *p = 0xff00_0000 | r << 16 | g << 8 | b;
        }
    });
}
