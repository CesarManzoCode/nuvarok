//! La hoja de píxeles y cómo se pinta en ella: polígonos con bordes suavizados
//! (cuatro líneas de muestreo por fila, cobertura exacta a lo ancho), recorte e
//! imágenes puestas con cualquier transformación. Dentro de los bucles solo hay
//! enteros.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::camino::{Matriz, Poligonos};
use crate::numeros::{piso, techo};

/// El lado más largo que se pinta.
pub const MAX_LADO: usize = 20_000;
/// Lo más que ocupa una hoja.
const MAX_BYTES: usize = 512 << 20;
/// Líneas de muestreo por fila de píxeles.
const SUB: i64 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Regla {
    Enrollado,
    ParImpar,
}

/// Cómo se mezcla lo que se pinta con lo que hay (PDF 32000-1 §11.3.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mezcla {
    #[default]
    Normal,
    Multiplicar,
    Pantalla,
    Oscurecer,
    Aclarar,
}

impl Mezcla {
    fn mezclar(self, debajo: u8, encima: u8) -> u8 {
        let (d, e) = (u32::from(debajo), u32::from(encima));
        match self {
            Mezcla::Normal => encima,
            Mezcla::Multiplicar => (d * e / 255) as u8,
            Mezcla::Pantalla => (d + e - d * e / 255) as u8,
            Mezcla::Oscurecer => debajo.min(encima),
            Mezcla::Aclarar => debajo.max(encima),
        }
    }
}

/// Dónde se deja pintar: una caja y, si el recorte no es un rectángulo recto, cuánto
/// deja pasar cada píxel.
#[derive(Clone)]
pub struct Recorte {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
    mascara: Option<Rc<Vec<u8>>>,
}

/// Algo que se puede poner en la hoja: una imagen o el resultado de una sombra.
pub trait Muestras {
    fn ancho(&self) -> u32;
    fn alto(&self) -> u32;
    /// El color y la opacidad del píxel (x, y), que está dentro.
    fn muestra(&self, x: u32, y: u32) -> [u8; 4];
}

/// Con qué se pinta.
#[derive(Clone, Copy)]
pub struct Tinta {
    pub color: [u8; 3],
    pub opacidad: u8,
    pub mezcla: Mezcla,
}

impl Default for Tinta {
    fn default() -> Tinta {
        Tinta { color: [0, 0, 0], opacidad: 255, mezcla: Mezcla::Normal }
    }
}

pub struct Lienzo {
    ancho: usize,
    alto: usize,
    /// 1 (gris) o 3 (rojo, verde y azul).
    canales: usize,
    datos: Vec<u8>,
}

/// La luminancia de un color (BT.601, como el resto del sistema).
pub fn gris_de(c: [u8; 3]) -> u8 {
    ((u32::from(c[0]) * 77 + u32::from(c[1]) * 150 + u32::from(c[2]) * 29) >> 8) as u8
}

impl Lienzo {
    pub fn nuevo(ancho: usize, alto: usize, gris: bool) -> Result<Lienzo, String> {
        let canales = if gris { 1 } else { 3 };
        let bytes = ancho.checked_mul(alto).and_then(|n| n.checked_mul(canales));
        let Some(bytes) = bytes.filter(|&n| n > 0 && n <= MAX_BYTES && ancho <= MAX_LADO && alto <= MAX_LADO) else {
            return Err(alloc::format!("una hoja de {}×{} píxeles no se puede dibujar", ancho, alto));
        };
        let mut datos = Vec::new();
        datos.try_reserve_exact(bytes).map_err(|_| alloc::format!("sin memoria para una hoja de {}×{}", ancho, alto))?;
        datos.resize(bytes, 255);
        Ok(Lienzo { ancho, alto, canales, datos })
    }

    pub fn ancho(&self) -> usize {
        self.ancho
    }

    pub fn alto(&self) -> usize {
        self.alto
    }

    pub fn gris(&self) -> bool {
        self.canales == 1
    }

    pub fn fila(&self, y: usize) -> &[u8] {
        let n = self.ancho * self.canales;
        self.datos.get(y.saturating_mul(n)..).and_then(|d| d.get(..n)).unwrap_or(&[])
    }

    pub fn blanquear(&mut self) {
        self.datos.fill(255);
    }

    pub fn todo(&self) -> Recorte {
        Recorte { x0: 0, y0: 0, x1: self.ancho, y1: self.alto, mascara: None }
    }

    /// Cuánto deja pasar el recorte en (x, y), dentro de su caja.
    #[inline]
    fn paso(&self, r: &Recorte, x: usize, y: usize) -> u32 {
        r.mascara.as_ref().map_or(255, |m| u32::from(m.get(y * self.ancho + x).copied().unwrap_or(0)))
    }

    /// Mezcla `color` en (x, y) con la opacidad `a` (0..=255).
    #[inline]
    fn poner(&mut self, x: usize, y: usize, color: [u8; 3], a: u32, mezcla: Mezcla) {
        if a == 0 {
            return;
        }
        let i = (y * self.ancho + x) * self.canales;
        let gris;
        let c: &[u8] = if self.canales == 1 {
            gris = [gris_de(color)];
            &gris
        } else {
            &color
        };
        let Some(d) = self.datos.get_mut(i..i + self.canales) else { return };
        for (d, &c) in d.iter_mut().zip(c) {
            let c = mezcla.mezclar(*d, c);
            *d = if a >= 255 { c } else { ((u32::from(c) * a + u32::from(*d) * (255 - a) + 127) / 255) as u8 };
        }
    }

    /// Rellena los polígonos.
    pub fn rellenar(&mut self, p: &Poligonos, regla: Regla, tinta: Tinta, recorte: &Recorte) {
        cubrir(p, regla, recorte, |y, x0, cobertura| {
            for (k, &c) in cobertura.iter().enumerate() {
                if c == 0 {
                    continue;
                }
                let x = x0 + k;
                let a = u32::from(c) * u32::from(tinta.opacidad) / 255;
                let a = a * self.paso(recorte, x, y) / 255;
                self.poner(x, y, tinta.color, a, tinta.mezcla);
            }
        });
    }

    /// Pinta la hoja entera de un gris.
    pub fn llenar(&mut self, gris: u8) {
        self.datos.fill(gris);
    }

    /// El recorte que además deja pasar cada píxel según lo claro que esté en
    /// `mascara` (las máscaras suaves de luminosidad).
    pub fn enmascarar(&self, mascara: &Lienzo, recorte: &Recorte) -> Recorte {
        let total = self.ancho * self.alto;
        let mut salida = Vec::new();
        if salida.try_reserve_exact(total).is_err() || mascara.ancho != self.ancho || mascara.alto != self.alto {
            return recorte.clone();
        }
        salida.resize(total, 0u8);
        for y in recorte.y0..recorte.y1 {
            let fila = mascara.fila(y);
            for x in recorte.x0..recorte.x1 {
                let gris = match mascara.canales {
                    1 => fila.get(x).copied().unwrap_or(0),
                    _ => fila.get(x * 3..x * 3 + 3).map_or(0, |p| gris_de([p[0], p[1], p[2]])),
                };
                if let Some(s) = salida.get_mut(y * self.ancho + x) {
                    *s = (u32::from(gris) * self.paso(recorte, x, y) / 255) as u8;
                }
            }
        }
        Recorte { x0: recorte.x0, y0: recorte.y0, x1: recorte.x1, y1: recorte.y1, mascara: Some(Rc::new(salida)) }
    }

    /// El recorte que queda al cortar `recorte` con los polígonos.
    pub fn cortar(&self, p: &Poligonos, regla: Regla, recorte: &Recorte) -> Recorte {
        // Un rectángulo recto de píxeles enteros no necesita máscara.
        if let Some((x0, y0, x1, y1)) = p.rectangulo() {
            let acotar = |v: f64, max: usize| (v.max(0.0) as usize).min(max);
            let mut r = recorte.clone();
            r.x0 = r.x0.max(acotar(piso(x0 + 0.5), self.ancho));
            r.y0 = r.y0.max(acotar(piso(y0 + 0.5), self.alto));
            r.x1 = r.x1.min(acotar(piso(x1 + 0.5).max(piso(x0 + 0.5) + 1.0), self.ancho)).max(r.x0);
            r.y1 = r.y1.min(acotar(piso(y1 + 0.5).max(piso(y0 + 0.5) + 1.0), self.alto)).max(r.y0);
            return r;
        }
        let mut mascara = Vec::new();
        let total = self.ancho * self.alto;
        if mascara.try_reserve_exact(total).is_err() {
            // Sin memoria se recorta solo por la caja.
            return recorte.clone();
        }
        mascara.resize(total, 0u8);
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        cubrir(p, regla, recorte, |y, xi, cobertura| {
            for (k, &c) in cobertura.iter().enumerate() {
                let x = xi + k;
                let v = (u32::from(c) * self.paso(recorte, x, y) / 255) as u8;
                if v != 0 {
                    if let Some(m) = mascara.get_mut(y * self.ancho + x) {
                        *m = v;
                    }
                    x0 = x0.min(x);
                    x1 = x1.max(x + 1);
                    y0 = y0.min(y);
                    y1 = y1.max(y + 1);
                }
            }
        });
        if x1 == 0 {
            return Recorte { x0: 0, y0: 0, x1: 0, y1: 0, mascara: None };
        }
        Recorte { x0, y0, x1, y1, mascara: Some(Rc::new(mascara)) }
    }

    /// Pone una imagen. `m` lleva sus píxeles (x a la derecha, y hacia abajo, de 0
    /// a ancho y alto) a la hoja.
    pub fn imagen(&mut self, img: &dyn Muestras, m: Matriz, opacidad: u8, mezcla: Mezcla, recorte: &Recorte) {
        let (w, h) = (f64::from(img.ancho()), f64::from(img.alto()));
        let Some(inv) = m.inversa() else { return };
        let esquinas = [m.aplicar(0.0, 0.0), m.aplicar(w, 0.0), m.aplicar(0.0, h), m.aplicar(w, h)];
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (x, y) in esquinas {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        if !(x1 > x0 && y1 > y0) || img.ancho() == 0 || img.alto() == 0 {
            return;
        }
        let hasta = |v: f64, max: usize| (v.max(0.0).min(1e9) as usize).min(max);
        let (xa, xb) = (hasta(piso(x0), recorte.x1).max(recorte.x0), hasta(techo(x1), recorte.x1));
        let (ya, yb) = (hasta(piso(y0), recorte.y1).max(recorte.y0), hasta(techo(y1), recorte.y1));
        // Coordenadas de la imagen en punto fijo de 16 bits.
        const UNO: f64 = 65536.0;
        let fijo = |v: f64| (v.clamp(-1e12, 1e12) * UNO) as i64;
        let (dux, dvx) = (fijo(inv.a), fijo(inv.b));
        let (duy, dvy) = (fijo(inv.c), fijo(inv.d));
        // Si una muestra cubre varios píxeles de origen, se toman cuatro.
        let paso_origen = dux.unsigned_abs().max(dvx.unsigned_abs()).max(duy.unsigned_abs()).max(dvy.unsigned_abs());
        let cuatro = paso_origen > (UNO as u64) * 3 / 2;
        let desvios: &[(i64, i64)] = if cuatro {
            &[(-1, -1), (1, -1), (-1, 1), (1, 1)]
        } else {
            &[(0, 0)]
        };
        let (ancho_f, alto_f) = (i64::from(img.ancho()) << 16, i64::from(img.alto()) << 16);
        for y in ya..yb {
            let (u0, v0) = inv.aplicar(xa as f64 + 0.5, y as f64 + 0.5);
            let (mut u, mut v) = (fijo(u0), fijo(v0));
            for x in xa..xb {
                let (mut suma, mut n) = ([0u32; 4], 0u32);
                let mut dentro = 0u32;
                for &(i, j) in desvios {
                    let su = u + (i * dux + j * duy) / 4;
                    let sv = v + (i * dvx + j * dvy) / 4;
                    if su >= 0 && sv >= 0 && su < ancho_f && sv < alto_f {
                        let c = img.muestra((su >> 16) as u32, (sv >> 16) as u32);
                        let a = u32::from(c[3]);
                        suma[0] += u32::from(c[0]) * a;
                        suma[1] += u32::from(c[1]) * a;
                        suma[2] += u32::from(c[2]) * a;
                        suma[3] += a;
                        dentro += 1;
                    }
                    n += 1;
                }
                if dentro > 0 && suma[3] > 0 {
                    let color = [(suma[0] / suma[3]) as u8, (suma[1] / suma[3]) as u8, (suma[2] / suma[3]) as u8];
                    let a = suma[3] / n * u32::from(opacidad) / 255;
                    let a = a * self.paso(recorte, x, y) / 255;
                    self.poner(x, y, color, a, mezcla);
                }
                u = u.saturating_add(dux);
                v = v.saturating_add(dvx);
            }
        }
    }

    /// Pinta cada píxel del recorte con lo que diga `color_en` de su centro.
    pub fn sombrear(
        &mut self,
        recorte: &Recorte,
        opacidad: u8,
        mezcla: Mezcla,
        mut color_en: impl FnMut(f64, f64) -> Option<[u8; 3]>,
    ) {
        for y in recorte.y0..recorte.y1 {
            for x in recorte.x0..recorte.x1 {
                let a = u32::from(opacidad) * self.paso(recorte, x, y) / 255;
                if a != 0
                    && let Some(c) = color_en(x as f64 + 0.5, y as f64 + 0.5)
                {
                    self.poner(x, y, c, a, mezcla);
                }
            }
        }
    }
}

/// Cuánto (0 a 255) cubren los polígonos cada píxel de la caja de `ancho` × `alto`
/// cuya esquina es (x0, y0).
pub fn cobertura(p: &Poligonos, regla: Regla, x0: usize, y0: usize, ancho: usize, alto: usize) -> Vec<u8> {
    let Some(n) = ancho.checked_mul(alto).filter(|&n| n <= MAX_BYTES) else { return Vec::new() };
    let mut salida = Vec::new();
    if salida.try_reserve_exact(n).is_err() {
        return salida;
    }
    salida.resize(n, 0);
    let recorte = Recorte { x0, y0, x1: x0.saturating_add(ancho), y1: y0.saturating_add(alto), mascara: None };
    cubrir(p, regla, &recorte, |y, x, fila| {
        let desde = (y - y0) * ancho + (x - x0);
        if let Some(d) = salida.get_mut(desde..desde + fila.len()) {
            d.copy_from_slice(fila);
        }
    });
    salida
}

struct Arista {
    /// En 1/256 de píxel, de arriba abajo.
    y0: i64,
    y1: i64,
    x0: i64,
    dx: i64,
    sentido: i32,
}

/// Recorre las filas que tocan los polígonos dentro de la caja del recorte y da la
/// cobertura (0..=255) de un tramo de cada una: `(y, desde x, coberturas)`.
fn cubrir(p: &Poligonos, regla: Regla, recorte: &Recorte, mut fila: impl FnMut(usize, usize, &[u8])) {
    if recorte.x1 <= recorte.x0 || recorte.y1 <= recorte.y0 {
        return;
    }
    let mut aristas: Vec<Arista> = Vec::new();
    let (mut xmin, mut xmax) = (i64::MAX, i64::MIN);
    for poligono in p.lista() {
        let n = poligono.len();
        for k in 0..n {
            // Cada polígono se cierra solo.
            let (a, b) = (poligono[k], poligono[(k + 1) % n]);
            xmin = xmin.min(i64::from(a.0));
            xmax = xmax.max(i64::from(a.0));
            if a.1 == b.1 {
                continue;
            }
            let (arriba, abajo, sentido) = if a.1 < b.1 { (a, b, 1) } else { (b, a, -1) };
            aristas.push(Arista {
                y0: i64::from(arriba.1),
                y1: i64::from(abajo.1),
                x0: i64::from(arriba.0),
                dx: i64::from(abajo.0) - i64::from(arriba.0),
                sentido,
            });
        }
    }
    if aristas.is_empty() {
        return;
    }
    aristas.sort_unstable_by_key(|a| a.y0);
    let primera = (aristas[0].y0 >> 8).max(recorte.y0 as i64);
    let ultima = aristas.iter().map(|a| a.y1).max().unwrap_or(0);
    let ultima = ((ultima + 255) >> 8).min(recorte.y1 as i64);
    let izquierda = (xmin >> 8).clamp(recorte.x0 as i64, recorte.x1 as i64);
    let derecha = ((xmax + 255) >> 8).clamp(recorte.x0 as i64, recorte.x1 as i64);
    if derecha <= izquierda || ultima <= primera {
        return;
    }
    let ancho = (derecha - izquierda) as usize;
    let mut acumulado = alloc::vec![0u16; ancho];
    let mut cobertura = alloc::vec![0u8; ancho];
    let mut activas: Vec<usize> = Vec::new();
    let mut siguiente = 0;
    let mut cruces: Vec<(i64, i32)> = Vec::new();
    for y in primera..ultima {
        while siguiente < aristas.len() && aristas[siguiente].y0 < (y + 1) << 8 {
            activas.push(siguiente);
            siguiente += 1;
        }
        activas.retain(|&i| aristas[i].y1 > y << 8);
        if activas.is_empty() {
            continue;
        }
        acumulado.fill(0);
        let mut tocada = false;
        for s in 0..SUB {
            let yy = (y << 8) + 256 / SUB / 2 + s * (256 / SUB);
            cruces.clear();
            for &i in &activas {
                let a = &aristas[i];
                if a.y0 <= yy && yy < a.y1 {
                    cruces.push((a.x0 + (yy - a.y0) * a.dx / (a.y1 - a.y0), a.sentido));
                }
            }
            cruces.sort_unstable_by_key(|c| c.0);
            let mut vueltas = 0i32;
            let mut inicio = 0i64;
            for &(x, sentido) in &cruces {
                let dentro = |v: i32| match regla {
                    Regla::Enrollado => v != 0,
                    Regla::ParImpar => v & 1 != 0,
                };
                let antes = dentro(vueltas);
                vueltas = vueltas.wrapping_add(if regla == Regla::ParImpar { 1 } else { sentido });
                match (antes, dentro(vueltas)) {
                    (false, true) => inicio = x,
                    (true, false) => {
                        let desde = (inicio - (izquierda << 8)).clamp(0, (ancho as i64) << 8);
                        let fin = (x - (izquierda << 8)).clamp(0, (ancho as i64) << 8);
                        if fin > desde {
                            tocada = true;
                            sumar(&mut acumulado, desde as usize, fin as usize);
                        }
                    }
                    _ => {}
                }
            }
        }
        if !tocada {
            continue;
        }
        for (c, &a) in cobertura.iter_mut().zip(&acumulado) {
            *c = a.min(255) as u8;
        }
        fila(y as usize, izquierda as usize, &cobertura);
    }
}

/// Suma a una línea de muestreo el tramo [desde, hasta) en 1/256 de píxel: un píxel
/// entero vale 64 (la cuarta parte).
fn sumar(fila: &mut [u16], desde: usize, hasta: usize) {
    let (a, b) = (desde >> 8, hasta >> 8);
    let parte = |n: usize| (n / SUB as usize) as u16;
    let mut mas = |i: usize, v: u16| {
        if let Some(p) = fila.get_mut(i) {
            *p = p.saturating_add(v);
        }
    };
    if a == b {
        mas(a, parte(hasta - desde));
        return;
    }
    mas(a, parte(256 - (desde & 255)));
    for i in a + 1..b {
        mas(i, parte(256));
    }
    mas(b, parte(hasta & 255));
}
