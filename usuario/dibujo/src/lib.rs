//! Dibujo por el procesador sobre píxeles ARGB (alfa sin premultiplicar): lo
//! que usan el escritorio y sus programas para verse. Todo se recorta a la
//! imagen y a la zona de recorte. Declaración: `docs/declaraciones/dibujo.md`.

#![no_std]

extern crate alloc;

pub mod borroso;
pub mod cuadrilla;
pub mod degradados;
pub mod efectos;
pub mod entero;
pub mod filtros;
pub mod formas;
pub mod imagenes;
pub mod rejilla;
pub mod sombras;
mod sse;
pub mod transiciones;
pub mod vidrios;

pub use sse::{mezclar_renglon, opaco, tenir_renglon};

use comun::fuente::{self, ALTO, ANCHO};

/// Un rectángulo; las coordenadas pueden caer fuera de la imagen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub ancho: i32,
    pub alto: i32,
}

impl Rect {
    pub const fn nuevo(x: i32, y: i32, ancho: i32, alto: i32) -> Rect {
        Rect { x, y, ancho, alto }
    }

    pub const fn derecha(&self) -> i32 {
        self.x + self.ancho
    }

    pub const fn abajo(&self) -> i32 {
        self.y + self.alto
    }

    pub const fn vacio(&self) -> bool {
        self.ancho <= 0 || self.alto <= 0
    }

    pub fn contiene(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.derecha() && y >= self.y && y < self.abajo()
    }

    pub fn cruzar(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let r = Rect::nuevo(x, y, self.derecha().min(o.derecha()) - x, self.abajo().min(o.abajo()) - y);
        if r.vacio() { Rect::default() } else { r }
    }

    /// El menor que cubre los dos.
    pub fn unir(&self, o: &Rect) -> Rect {
        if self.vacio() {
            return *o;
        }
        if o.vacio() {
            return *self;
        }
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect::nuevo(x, y, self.derecha().max(o.derecha()) - x, self.abajo().max(o.abajo()) - y)
    }

    /// Encogido `n` por cada lado (crecido si es negativo).
    pub fn encoger(&self, n: i32) -> Rect {
        Rect::nuevo(self.x + n, self.y + n, self.ancho - 2 * n, self.alto - 2 * n)
    }
}

/// Para dividir entre un alfa multiplicando: exacto con lo que cabe en 16 bits.
static ENTRE: [u32; 256] = {
    let mut t = [0; 256];
    let mut i = 1;
    while i < 256 {
        t[i] = (1u32 << 24).div_ceil(i as u32);
        i += 1;
    }
    t
};

/// `encima` sobre `debajo`, con el alfa de `encima` por `cobertura` (0 a 255).
pub fn mezclar(debajo: u32, encima: u32, cobertura: u32) -> u32 {
    let a = (encima >> 24) * cobertura / 255;
    match a {
        0 => return debajo,
        255 => return encima,
        _ => {}
    }
    let da = debajo >> 24;
    // El caso de siempre, sin dividir (mismos píxeles).
    if da == 255 {
        return mezclar_opaco(debajo, encima, cobertura);
    }
    // Sobre algo opaco el resultado es opaco; si no, se compone el alfa.
    let ra = a + da * (255 - a) / 255;
    let mut sale = ra << 24;
    let (queda, entre) = (da * (255 - a) / 255, u64::from(ENTRE[ra as usize & 0xff]));
    for s in [0, 8, 16] {
        let (e, d) = (encima >> s & 0xff, debajo >> s & 0xff);
        let c = (u64::from(e * a + d * queda) * entre >> 24) as u32;
        sale |= c.min(255) << s;
    }
    sale
}

/// Como `mezclar` cuando `debajo` es opaco (mismos píxeles), sin dividir: es
/// la mezcla de los bucles que recorren la pantalla entera.
#[inline(always)]
pub fn mezclar_opaco(debajo: u32, encima: u32, cobertura: u32) -> u32 {
    let a = ((encima >> 24) * cobertura + 1 + ((encima >> 24) * cobertura >> 8)) >> 8;
    match a {
        0 => return debajo,
        255 => return encima,
        _ => {}
    }
    // Rojo y azul a la vez, en carriles de 16 bits: 255 × 255 cabe.
    let rb = (encima & 0x00ff_00ff) * a + (debajo & 0x00ff_00ff) * (255 - a);
    let g = (encima >> 8 & 0xff) * a + (debajo >> 8 & 0xff) * (255 - a);
    let rb = (rb + 0x0001_0001 + (rb >> 8 & 0x00ff_00ff)) >> 8 & 0x00ff_00ff;
    let g = (g + 1 + (g >> 8)) >> 8;
    0xff00_0000 | rb | g << 8
}

/// Una imagen donde se dibuja.
pub struct Lienzo<'a> {
    pub pixeles: &'a mut [u32],
    pub ancho: i32,
    pub alto: i32,
    /// Píxeles de un renglón al siguiente.
    pub paso: usize,
    recorte: Rect,
    /// Lo que hay en `pixeles`: todo, o solo unos renglones.
    limite: Rect,
}

impl<'a> Lienzo<'a> {
    /// `None` si `pixeles` no alcanza.
    pub fn nuevo(pixeles: &'a mut [u32], ancho: u32, alto: u32, paso: usize) -> Option<Lienzo<'a>> {
        let necesita = paso.checked_mul(alto as usize)?;
        if ancho as usize > paso || pixeles.len() < necesita {
            return None;
        }
        let (ancho, alto) = (i32::try_from(ancho).ok()?, i32::try_from(alto).ok()?);
        let todo = Rect::nuevo(0, 0, ancho, alto);
        Some(Lienzo { pixeles, ancho, alto, paso, recorte: todo, limite: todo })
    }

    /// Una imagen de `ancho`×`alto` de la que solo se tienen los renglones que
    /// caben en `pixeles`, desde `y`: lo demás no se dibuja.
    pub fn tira(pixeles: &'a mut [u32], ancho: i32, alto: i32, y: i32) -> Lienzo<'a> {
        let paso = ancho.max(1) as usize;
        let hay = (pixeles.len() / paso) as i32;
        let limite = Rect::nuevo(0, y, ancho, hay).cruzar(&Rect::nuevo(0, 0, ancho, alto));
        // Vacío, el cruce no guarda dónde empieza.
        let limite = Rect { y, ..limite };
        Lienzo { pixeles, ancho, alto, paso, recorte: limite, limite }
    }

    pub fn todo(&self) -> Rect {
        Rect::nuevo(0, 0, self.ancho, self.alto)
    }

    /// Lo que se dibuje desde ahora cae solo dentro de `r`. Devuelve el anterior.
    pub fn recortar(&mut self, r: Rect) -> Rect {
        let antes = self.recorte;
        self.recorte = r.cruzar(&self.limite);
        antes
    }

    pub fn recorte(&self) -> Rect {
        self.recorte
    }

    /// El renglón `y` entre `x` y `x + ancho`, ya recortado: su primera columna y sus píxeles.
    pub fn renglon(&mut self, y: i32, x: i32, ancho: i32) -> Option<(i32, &mut [u32])> {
        let r = Rect::nuevo(x, y, ancho, 1).cruzar(&self.recorte);
        if r.vacio() {
            return None;
        }
        let i = (y - self.limite.y) as usize * self.paso + r.x as usize;
        Some((r.x, &mut self.pixeles[i..i + r.ancho as usize]))
    }

    pub fn punto(&mut self, x: i32, y: i32, color: u32, cobertura: u32) {
        if let Some((_, p)) = self.renglon(y, x, 1) {
            p[0] = mezclar(p[0], color, cobertura);
        }
    }

    /// Pone el color tal cual, con su alfa.
    pub fn poner(&mut self, r: Rect, color: u32) {
        for y in r.y.max(self.recorte.y)..r.abajo().min(self.recorte.abajo()) {
            if let Some((_, p)) = self.renglon(y, r.x, r.ancho) {
                p.fill(color);
            }
        }
    }

    /// Mezcla el color con lo que hay.
    pub fn llenar(&mut self, r: Rect, color: u32) {
        if color >> 24 == 255 {
            return self.poner(r, color);
        }
        for y in r.y.max(self.recorte.y)..r.abajo().min(self.recorte.abajo()) {
            if let Some((_, p)) = self.renglon(y, r.x, r.ancho) {
                p.iter_mut().for_each(|p| *p = mezclar(*p, color, 255));
            }
        }
    }

    /// Rectángulo de esquinas redondas, con el borde suavizado.
    pub fn redondo(&mut self, r: Rect, radio: i32, color: u32) {
        for y in r.y.max(self.recorte.y)..r.abajo().min(self.recorte.abajo()) {
            let Some((x0, p)) = self.renglon(y, r.x, r.ancho) else { continue };
            for (i, p) in p.iter_mut().enumerate() {
                *p = mezclar(*p, color, cobertura(&r, radio, x0 + i as i32, y));
            }
        }
    }

    /// El borde, de `grueso` píxeles hacia adentro.
    pub fn marco(&mut self, r: Rect, radio: i32, grueso: i32, color: u32) {
        let dentro = r.encoger(grueso);
        for y in r.y.max(self.recorte.y)..r.abajo().min(self.recorte.abajo()) {
            let Some((x0, p)) = self.renglon(y, r.x, r.ancho) else { continue };
            for (i, p) in p.iter_mut().enumerate() {
                let x = x0 + i as i32;
                let c = cobertura(&r, radio, x, y);
                let hueco = if dentro.vacio() { 0 } else { cobertura(&dentro, (radio - grueso).max(0), x, y) };
                *p = mezclar(*p, color, c.saturating_sub(hueco));
            }
        }
    }

    /// Escribe `texto` desde (x, y) con `escala` y devuelve la columna que sigue.
    pub fn texto(&mut self, x: i32, y: i32, texto: &str, escala: i32, color: u32) -> i32 {
        let mut x = x;
        for c in texto.chars() {
            self.caracter(x, y, c, escala, color);
            x += ANCHO as i32 * escala;
        }
        x
    }

    pub fn caracter(&mut self, x: i32, y: i32, c: char, escala: i32, color: u32) {
        let caja = Rect::nuevo(x, y, ANCHO as i32 * escala, ALTO as i32 * escala);
        let visto = caja.cruzar(&self.recorte);
        if c == ' ' || visto.vacio() {
            return;
        }
        let glifo = fuente::glifo(c);
        for py in visto.y..visto.abajo() {
            let bits = glifo[((py - y) / escala) as usize];
            if bits == 0 {
                continue;
            }
            let Some((x0, p)) = self.renglon(py, visto.x, visto.ancho) else { continue };
            let fin = x0 + p.len() as i32;
            // Los píxeles encendidos seguidos se ponen de una vez.
            let mut col = 0;
            while col < ANCHO as i32 {
                if bits & (0x80 >> col) == 0 {
                    col += 1;
                    continue;
                }
                let desde = col;
                while col < ANCHO as i32 && bits & (0x80 >> col) != 0 {
                    col += 1;
                }
                let (a, b) = ((x + desde * escala).clamp(x0, fin), (x + col * escala).clamp(x0, fin));
                let tramo = &mut p[(a - x0) as usize..(b - x0) as usize];
                if color >> 24 == 255 {
                    tramo.fill(color);
                } else {
                    tramo.iter_mut().for_each(|p| *p = mezclar(*p, color, 255));
                }
            }
        }
    }

    /// Texto recortado a `r`, centrado en vertical, con `…` si no cabe.
    pub fn renglon_de_texto(&mut self, r: Rect, texto: &str, escala: i32, color: u32) {
        let caben = (r.ancho / (ANCHO as i32 * escala)).max(0) as usize;
        let y = r.y + (r.alto - ALTO as i32 * escala) / 2;
        let antes = self.recortar(r.cruzar(&self.recorte));
        if texto.chars().count() <= caben {
            self.texto(r.x, y, texto, escala, color);
        } else if caben > 0 {
            let mut x = r.x;
            for c in texto.chars().take(caben - 1) {
                self.caracter(x, y, c, escala, color);
                x += ANCHO as i32 * escala;
            }
            self.caracter(x, y, '…', escala, color);
        }
        self.recorte = antes;
    }
}

/// Ancho en píxeles de un texto.
pub fn ancho_texto(texto: &str, escala: i32) -> i32 {
    texto.chars().count() as i32 * ANCHO as i32 * escala
}

pub const fn alto_texto(escala: i32) -> i32 {
    ALTO as i32 * escala
}

/// Cuánto (0 a 255) del píxel (x, y) cubre el rectángulo de esquinas redondas.
pub fn cobertura(r: &Rect, radio: i32, x: i32, y: i32) -> u32 {
    if !r.contiene(x, y) {
        return 0;
    }
    let radio = radio.min(r.ancho / 2).min(r.alto / 2);
    if radio <= 0 {
        return 255;
    }
    // Distancia al borde recto más cercano; fuera de las esquinas está lleno.
    let dx = (x - r.x).min(r.derecha() - 1 - x);
    let dy = (y - r.y).min(r.abajo() - 1 - y);
    if dx >= radio || dy >= radio {
        return 255;
    }
    // Cuántas de 16 muestras del píxel caen dentro del círculo (en octavos).
    let mut dentro = 0;
    for my in [1, 3, 5, 7] {
        for mx in [1, 3, 5, 7] {
            let (a, b) = ((radio - dx) * 8 - mx, (radio - dy) * 8 - my);
            if a * a + b * b <= radio * radio * 64 {
                dentro += 1;
            }
        }
    }
    dentro * 255 / 16
}
