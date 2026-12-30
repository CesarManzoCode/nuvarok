//! Filtros de color de una zona. Todos son matrices de 3×4, así que varios se
//! juntan en una antes de recorrer los píxeles.

use crate::Lienzo;
use crate::entero::{coseno, seno};
use crate::formas::Forma;

const UNO: i32 = 4096;
/// Lo que pesa cada canal en la luz (rojo, verde, azul).
const LUZ: [i32; 3] = [871, 2929, 296];

/// Filas rojo, verde y azul; columnas rojo, verde, azul y lo que se suma (en
/// niveles de 0 a 255). Todo en Q12.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Filtro(pub [[i32; 4]; 3]);

impl Default for Filtro {
    fn default() -> Filtro {
        Filtro([[UNO, 0, 0, 0], [0, UNO, 0, 0], [0, 0, UNO, 0]])
    }
}

fn parte(pct: i32) -> i32 {
    pct.clamp(0, 1000) * UNO / 100
}

/// `a` y `b` en proporción `t` (Q12).
pub fn entre(a: Filtro, b: Filtro, t: i32) -> Filtro {
    let t = t.clamp(0, UNO);
    let mut m = a.0;
    for (f, fila) in m.iter_mut().enumerate() {
        for (c, v) in fila.iter_mut().enumerate() {
            *v += ((i64::from(b.0[f][c] - *v) * i64::from(t)) >> 12) as i32;
        }
    }
    Filtro(m)
}

impl Filtro {
    /// Una matriz escrita a mano, en milésimas; la cuarta columna, en niveles.
    pub fn matriz(milesimas: [[i32; 4]; 3]) -> Filtro {
        Filtro(milesimas.map(|f| {
            let v = |x: i32| x.clamp(-10_000, 10_000) * UNO / 1000;
            [v(f[0]), v(f[1]), v(f[2]), f[3].clamp(-255, 255) * UNO]
        }))
    }

    pub fn brillo(pct: i32) -> Filtro {
        let k = parte(pct);
        Filtro([[k, 0, 0, 0], [0, k, 0, 0], [0, 0, k, 0]])
    }

    pub fn contraste(pct: i32) -> Filtro {
        let k = parte(pct);
        let s = 128 * (UNO - k);
        Filtro([[k, 0, 0, s], [0, k, 0, s], [0, 0, k, s]])
    }

    pub fn saturacion(pct: i32) -> Filtro {
        let k = parte(pct);
        let mut m = [[0; 4]; 3];
        for (f, fila) in m.iter_mut().enumerate() {
            for c in 0..3 {
                let propio = if f == c { UNO } else { 0 };
                fila[c] = LUZ[c] + (((propio - LUZ[c]) * k) >> 12);
            }
        }
        Filtro(m)
    }

    pub fn gris(pct: i32) -> Filtro {
        Filtro::saturacion(100 - pct.clamp(0, 100))
    }

    pub fn inversion(pct: i32) -> Filtro {
        let p = parte(pct.min(100));
        let (k, s) = (UNO - 2 * p, 255 * p);
        Filtro([[k, 0, 0, s], [0, k, 0, s], [0, 0, k, s]])
    }

    pub fn sepia(pct: i32) -> Filtro {
        let sepia = Filtro::matriz([[393, 769, 189, 0], [349, 686, 168, 0], [272, 534, 131, 0]]);
        entre(Filtro::default(), sepia, parte(pct.min(100)))
    }

    /// Lleva hacia la luz de cada píxel teñida de `color`.
    pub fn tinte(color: u32, pct: i32) -> Filtro {
        let mut m = [[0; 4]; 3];
        for (f, fila) in m.iter_mut().enumerate() {
            let canal = (color >> (16 - 8 * f) & 0xff) as i32;
            for c in 0..3 {
                fila[c] = LUZ[c] * canal / 255;
            }
        }
        entre(Filtro::default(), Filtro(m), parte(pct.min(100)))
    }

    /// Gira el tono `angulo` (65536 partes de vuelta) sin cambiar la luz.
    pub fn tono(angulo: i32) -> Filtro {
        let (c, s) = (coseno(angulo) >> 4, seno(angulo) >> 4);
        // Parte fija, parte del coseno y parte del seno, en milésimas.
        const M: [[[i32; 3]; 3]; 3] = [
            [[213, 787, -213], [715, -715, -715], [72, -72, 928]],
            [[213, -213, 143], [715, 285, 140], [72, -72, -283]],
            [[213, -213, -787], [715, -715, 715], [72, 928, 72]],
        ];
        let mut m = [[0; 4]; 3];
        for (f, fila) in m.iter_mut().enumerate() {
            for col in 0..3 {
                let [a, b, d] = M[f][col];
                fila[col] = (a * UNO + b * c + d * s) / 1000;
            }
        }
        Filtro(m)
    }

    /// Primero `self` y después `otro`, en una sola matriz.
    pub fn y(&self, otro: &Filtro) -> Filtro {
        let mut m = [[0; 4]; 3];
        for (f, fila) in m.iter_mut().enumerate() {
            for (c, v) in fila.iter_mut().enumerate() {
                let mut suma: i64 = (0..3).map(|k| i64::from(otro.0[f][k]) * i64::from(self.0[k][c])).sum();
                suma >>= 12;
                if c == 3 {
                    suma += i64::from(otro.0[f][3]);
                }
                *v = suma.clamp(-(1 << 28), 1 << 28) as i32;
            }
        }
        Filtro(m)
    }

    /// El color filtrado; el alfa no cambia.
    pub fn color(&self, p: u32) -> u32 {
        let v = [i64::from(p >> 16 & 0xff), i64::from(p >> 8 & 0xff), i64::from(p & 0xff)];
        let canal = |f: &[i32; 4]| {
            let s: i64 = (0..3).map(|k| i64::from(f[k]) * v[k]).sum::<i64>() + i64::from(f[3]);
            ((s + 2048) >> 12).clamp(0, 255) as u32
        };
        p & 0xff00_0000 | canal(&self.0[0]) << 16 | canal(&self.0[1]) << 8 | canal(&self.0[2])
    }

    /// Filtra lo que ya hay dentro de `forma`.
    pub fn aplicar(&self, l: &mut Lienzo<'_>, forma: &Forma) {
        let visto = forma.r.cruzar(&l.recorte());
        for y in visto.y..visto.abajo() {
            let Some((x0, p)) = l.renglon(y, visto.x, visto.ancho) else { continue };
            for (i, p) in p.iter_mut().enumerate() {
                match forma.cobertura(x0 + i as i32, y) {
                    0 => {}
                    255 => *p = self.color(*p),
                    c => *p = crate::efectos::color_entre(*p, self.color(*p), c + 1),
                }
            }
        }
    }
}
