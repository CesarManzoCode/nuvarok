//! Rectángulos y marcos con un radio distinto en cada esquina, un grosor
//! distinto en cada lado, cuatro estilos de línea y la esquina de círculo a
//! superelipse.

use crate::degradados::Tinta;
use crate::entero::{Curva, potencia};
use crate::{Lienzo, Rect};

/// Exponente de la esquina circular, en centésimas.
pub const CIRCULO: u32 = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trazo {
    #[default]
    Solido,
    Rayas,
    Puntos,
    Doble,
}

#[derive(Clone, Copy)]
pub struct Forma {
    pub r: Rect,
    /// `(horizontal, vertical)` de arriba izquierda, arriba derecha, abajo
    /// derecha y abajo izquierda.
    esquinas: [(i32, i32); 4],
    exponente: u32,
    curva: Option<&'static Curva>,
}

/// Si la muestra a `(a, b)` del centro de la esquina cae dentro.
fn dentro(a: i64, b: i64, ra: i64, rb: i64, exponente: u32, curva: Option<&Curva>) -> bool {
    let (a, b) = (a.max(0), b.max(0));
    if exponente == CIRCULO {
        a * a * rb * rb + b * b * ra * ra <= ra * ra * rb * rb
    } else {
        let p = |v: i64, r: i64| {
            let v = ((v << 16) / r) as u32;
            u64::from(curva.map_or_else(|| potencia(v, exponente), |c| c.en(v)))
        };
        p(a, ra) + p(b, rb) <= 65536
    }
}

impl Forma {
    /// `radios`: arriba izquierda, arriba derecha, abajo derecha, abajo
    /// izquierda. Si no caben, se encogen todos en la misma proporción.
    pub fn nueva(r: Rect, radios: [i32; 4], exponente: u32) -> Forma {
        let radios = radios.map(|v| v.clamp(0, 2048));
        let [a, b, c, d] = radios;
        let (ancho, alto) = (i64::from(r.ancho.max(0)), i64::from(r.alto.max(0)));
        let mut factor = 65536_i64;
        for (suma, lado) in [(a + b, ancho), (d + c, ancho), (a + d, alto), (b + c, alto)] {
            if i64::from(suma) > lado {
                factor = factor.min((lado << 16) / i64::from(suma));
            }
        }
        let esquinas = radios.map(|v| {
            let v = ((i64::from(v) * factor) >> 16) as i32;
            (v, v)
        });
        let exponente = exponente.clamp(50, 1000);
        let curva = if exponente == CIRCULO || radios == [0; 4] { None } else { Curva::de(exponente) };
        Forma { r, esquinas, exponente, curva }
    }

    /// Cuánto (0 a 255) del píxel `(x, y)` cubre.
    pub fn cobertura(&self, x: i32, y: i32) -> u32 {
        let r = &self.r;
        if !r.contiene(x, y) {
            return 0;
        }
        let (izq, arriba) = (x - r.x, y - r.y);
        let (der, abajo) = (r.derecha() - 1 - x, r.abajo() - 1 - y);
        for (k, (dx, dy)) in [(izq, arriba), (der, arriba), (der, abajo), (izq, abajo)].into_iter().enumerate() {
            let (rx, ry) = self.esquinas[k];
            if dx >= rx || dy >= ry {
                continue;
            }
            let (ra, rb) = (i64::from(rx) * 8, i64::from(ry) * 8);
            let (a, b) = (ra - i64::from(dx) * 8, rb - i64::from(dy) * 8);
            let (e, k) = (self.exponente, self.curva);
            if dentro(a - 1, b - 1, ra, rb, e, k) {
                return 255;
            }
            if !dentro(a - 7, b - 7, ra, rb, e, k) {
                return 0;
            }
            let mut n = 0;
            for my in [1, 3, 5, 7] {
                for mx in [1, 3, 5, 7] {
                    n += u32::from(dentro(a - mx, b - my, ra, rb, e, k));
                }
            }
            return n * 255 / 16;
        }
        255
    }

    /// El hueco que dejan los grosores `[arriba, derecha, abajo, izquierda]`.
    pub fn interior(&self, g: [i32; 4]) -> Forma {
        let [arriba, derecha, abajo, izquierda] = g;
        let r = Rect::nuevo(
            self.r.x + izquierda,
            self.r.y + arriba,
            self.r.ancho - izquierda - derecha,
            self.r.alto - arriba - abajo,
        );
        let lados = [(izquierda, arriba), (derecha, arriba), (derecha, abajo), (izquierda, abajo)];
        let mut esquinas = self.esquinas;
        for (e, (h, v)) in esquinas.iter_mut().zip(lados) {
            *e = ((e.0 - h).max(0), (e.1 - v).max(0));
            if e.0 == 0 || e.1 == 0 {
                *e = (0, 0);
            }
        }
        Forma { r, esquinas, exponente: self.exponente, curva: self.curva }
    }

    /// Los anchos de las esquinas de la izquierda y de la derecha en el renglón `y`.
    pub fn en_renglon(&self, y: i32) -> (i32, i32) {
        let (arriba, abajo) = (y - self.r.y, self.r.abajo() - 1 - y);
        let [a, b, c, d] = self.esquinas;
        let si = |e: (i32, i32), v: i32| if v < e.1 { e.0 } else { 0 };
        (si(a, arriba).max(si(d, abajo)), si(b, arriba).max(si(c, abajo)))
    }

    pub fn llenar(&self, l: &mut Lienzo<'_>, tinta: &Tinta<'_>, cobertura: u32) {
        let r = self.r;
        let visto = r.cruzar(&l.recorte());
        for y in visto.y..visto.abajo() {
            let (izq, der) = self.en_renglon(y);
            let Some((x0, p)) = l.renglon(y, visto.x, visto.ancho) else { continue };
            let largo = p.len() as i32;
            let a = (r.x + izq - x0).clamp(0, largo);
            let b = (r.derecha() - der - x0).clamp(a, largo);
            for (desde, hasta) in [(0, a), (b, largo)] {
                for i in desde..hasta {
                    let x = x0 + i;
                    let c = self.cobertura(x, y) * cobertura.min(255) / 255;
                    tinta.tramo(&mut p[i as usize..=i as usize], x, y, c);
                }
            }
            tinta.tramo(&mut p[a as usize..b as usize], x0 + a, y, cobertura.min(255));
        }
    }

    /// El borde hacia adentro, con los grosores `[arriba, derecha, abajo,
    /// izquierda]`.
    pub fn marco(&self, l: &mut Lienzo<'_>, grosor: [i32; 4], trazo: Trazo, tinta: &Tinta<'_>, cobertura: u32) {
        let grosor = grosor.map(|g| g.clamp(0, 4096));
        if grosor == [0; 4] {
            return;
        }
        let gmax = grosor.into_iter().max().unwrap_or(0);
        // La línea doble son dos anillos de un tercio.
        let doble = trazo == Trazo::Doble && gmax >= 3;
        let tercio = grosor.map(|g| (g + 2) / 3);
        let mut salto = [0; 4];
        for k in 0..4 {
            salto[k] = grosor[k] - tercio[k];
        }
        let dentro = self.interior(grosor);
        let primero = self.interior(tercio);
        let segundo = self.interior(salto);
        let cubre = |x: i32, y: i32| {
            let fuera = self.cobertura(x, y);
            if doble {
                let a = fuera.saturating_sub(primero.cobertura(x, y));
                let b = segundo.cobertura(x, y).saturating_sub(dentro.cobertura(x, y));
                (a + b).min(255)
            } else if dentro.r.vacio() {
                fuera
            } else {
                fuera.saturating_sub(dentro.cobertura(x, y))
            }
        };
        let punteado = matches!(trazo, Trazo::Rayas | Trazo::Puntos);
        let r = self.r;
        let visto = r.cruzar(&l.recorte());
        let [a, b, c, d] = self.esquinas;
        let (ancho_izq, ancho_der) = (a.0.max(d.0).max(grosor[3]), b.0.max(c.0).max(grosor[1]));
        for y in visto.y..visto.abajo() {
            // Entre los bordes de arriba y de abajo solo hay línea a los lados.
            let lados = !dentro.r.vacio()
                && y >= dentro.r.y
                && y < dentro.r.abajo()
                && ancho_izq + ancho_der < r.ancho;
            let tramos = if lados {
                [(r.x, ancho_izq), (r.derecha() - ancho_der, ancho_der)]
            } else {
                [(r.x, r.ancho), (0, 0)]
            };
            for (x, ancho) in tramos {
                if ancho <= 0 {
                    continue;
                }
                let (izq, der) = self.en_renglon(y);
                let (hizq, hder) = dentro.en_renglon(y);
                // En la parte recta de un renglón todos los píxeles cubren igual.
                let recta = (
                    r.x + izq.max(hizq + grosor[3]).max(grosor[3]),
                    r.derecha() - der.max(hder + grosor[1]).max(grosor[1]),
                );
                let Some((x0, p)) = l.renglon(y, x, ancho) else { continue };
                let largo = p.len() as i32;
                let (mut a, mut b) = (largo, largo);
                if !punteado && recta.1 > recta.0 {
                    a = (recta.0 - x0).clamp(0, largo);
                    b = (recta.1 - x0).clamp(a, largo);
                }
                for (desde, hasta) in [(0, a), (b, largo)] {
                    for i in desde..hasta {
                        let x = x0 + i;
                        let mut c = cubre(x, y);
                        if c != 0 && punteado {
                            c = c * self.patron(x, y, grosor, trazo) / 255;
                        }
                        tinta.tramo(&mut p[i as usize..=i as usize], x, y, c * cobertura.min(255) / 255);
                    }
                }
                if b > a {
                    let c = cubre(x0 + a, y) * cobertura.min(255) / 255;
                    tinta.tramo(&mut p[a as usize..b as usize], x0 + a, y, c);
                }
            }
        }
    }

    /// Cuánto deja pasar el dibujo de rayas o puntos en `(x, y)`.
    fn patron(&self, x: i32, y: i32, grosor: [i32; 4], trazo: Trazo) -> u32 {
        let r = self.r;
        let (u, v) = (x - r.x, y - r.y);
        let distancia = [v, r.ancho - 1 - u, r.alto - 1 - v, u];
        // El lado al que toca el píxel, según los grosores.
        let mut lado = 0;
        let mut mejor = i64::MAX;
        for k in 0..4 {
            if grosor[k] > 0 {
                let m = (i64::from(distancia[k]) << 16) / i64::from(grosor[k]);
                if m < mejor {
                    (lado, mejor) = (k, m);
                }
            }
        }
        let (w, h) = (i64::from(r.ancho), i64::from(r.alto));
        let (u, v) = (i64::from(u), i64::from(v));
        // Recorrido del contorno desde arriba a la izquierda.
        let s = match lado {
            0 => u,
            1 => w + v,
            2 => w + h + (w - 1 - u),
            _ => 2 * w + h + (h - 1 - v),
        };
        let g = i64::from(grosor[lado].max(1));
        let contorno = (2 * (w + h)).max(1);
        let periodo = if trazo == Trazo::Puntos { 2 * g } else { 5 * g };
        // Un número entero de periodos: no queda costura.
        let n = ((contorno + periodo / 2) / periodo).max(1);
        let fase = (((2 * s + 1) * n << 15) / contorno) & 0xffff;
        if trazo == Trazo::Rayas {
            return if fase < 65536 * 3 / 5 { 255 } else { 0 };
        }
        if self.esquinas != [(0, 0); 4] {
            let (izq, der) = self.en_renglon(y);
            if x < r.x + izq || x >= r.derecha() - der {
                return if fase < 32768 { 255 } else { 0 };
            }
        }
        // Un disco: distancias en octavos de píxel al centro del punto.
        let a = (((fase - 32768) * contorno / n) >> 13).abs();
        let b = i64::from(distancia[lado]) * 8 + 4 - g * 4;
        let mut n = 0;
        for i in [-3, -1, 1, 3] {
            for j in [-3, -1, 1, 3] {
                n += u32::from((a + i) * (a + i) + (b + j) * (b + j) <= g * g * 16);
            }
        }
        n * 255 / 16
    }
}
