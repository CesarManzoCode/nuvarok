//! Sombras de afuera y de adentro con desplazamiento, desenfoque, extensión,
//! color y potencia de caída. La máscara se calcula una vez para una caja
//! reducida y se estira al pintarla en cualquier tamaño.

use alloc::vec;
use alloc::vec::Vec;

use crate::degradados::{Tinta, tapado};
use crate::entero::potencia;
use crate::formas::Forma;
use crate::{Lienzo, Rect};

/// Lo que da forma a la máscara; el color no, que se pone al pintar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Geometria {
    pub radios: [i32; 4],
    pub exponente: u32,
    pub x: i32,
    pub y: i32,
    pub desenfoque: i32,
    pub extension: i32,
    /// Exponente de la caída, en centésimas (100 = tal cual).
    pub potencia: u32,
    pub interior: bool,
}

impl Geometria {
    fn acotada(mut self) -> Geometria {
        self.radios = self.radios.map(|r| r.clamp(0, 256));
        (self.x, self.y) = (self.x.clamp(-128, 128), self.y.clamp(-128, 128));
        (self.desenfoque, self.extension) = (self.desenfoque.clamp(0, 128), self.extension.clamp(-128, 128));
        self.potencia = self.potencia.clamp(10, 1000);
        self
    }

    fn alrededor(&self) -> i32 {
        self.desenfoque + self.extension.abs() + self.x.abs().max(self.y.abs()) + 1
    }

    /// Lo que sobresale de la caja.
    fn margen(&self) -> i32 {
        if self.interior { 0 } else { self.alrededor() }
    }

    /// Desde dónde, contado del borde de la caja, ya no cambia nada.
    fn borde(&self) -> i32 {
        self.alrededor() + self.radios.into_iter().max().unwrap_or(0) + self.extension.abs() + 1
    }

    /// El tamaño reducido que le toca a una caja: con él se busca en la caché.
    pub fn reducida(&self, ancho: i32, alto: i32) -> (i32, i32) {
        let lado = 2 * self.acotada().borde() + 1;
        (ancho.clamp(0, lado), alto.clamp(0, lado))
    }

    /// Lo que la sombra de `r` ocupa como mucho.
    pub fn alcance(&self, r: Rect) -> Rect {
        r.encoger(-self.acotada().margen())
    }
}

/// Desenfoca una máscara de `ancho` por renglón en tres cajas que suman
/// `radio`; fuera de ella vale cero.
pub fn desenfocar_mascara(m: &mut [u8], ancho: usize, radio: usize, aux: &mut Vec<u8>) {
    if ancho == 0 || radio == 0 || m.len() < ancho {
        return;
    }
    let alto = m.len() / ancho;
    aux.clear();
    aux.resize(ancho * alto, 0);
    for r in [(radio + 2) / 3, (radio + 1) / 3, radio / 3] {
        if r != 0 {
            // Cada pasada escribe traspuesto y la segunda lo endereza.
            pasada(&m[..ancho * alto], aux, ancho, alto, r);
            pasada(aux, &mut m[..ancho * alto], alto, ancho, r);
        }
    }
}

fn pasada(de: &[u8], a: &mut [u8], ancho: usize, alto: usize, radio: usize) {
    let n = 2 * radio as u32 + 1;
    // Entre `n`, multiplicando.
    let entre = (1u64 << 32).div_ceil(u64::from(n));
    for y in 0..alto {
        let fila = &de[y * ancho..(y + 1) * ancho];
        let en = |x: usize| u32::from(fila.get(x).copied().unwrap_or(0));
        let mut suma: u32 = (0..=radio).map(en).sum();
        for x in 0..ancho {
            a[x * alto + y] = (u64::from(suma + n / 2) * entre >> 32) as u8;
            suma += en(x + radio + 1);
            if x >= radio {
                suma -= en(x - radio);
            }
        }
    }
}

fn cubrir(m: &mut [u8], ancho: i32, forma: &Forma) {
    for (i, v) in m.iter_mut().enumerate() {
        *v = forma.cobertura(i as i32 % ancho, i as i32 / ancho) as u8;
    }
}

/// Una sombra preparada.
pub struct SombraLista {
    pub geometria: Geometria,
    /// El tamaño reducido de la caja.
    ancho: i32,
    alto: i32,
    /// De `(ancho + 2 margen)` por `(alto + 2 margen)`.
    mascara: Vec<u8>,
}

impl SombraLista {
    /// Para una caja de `ancho`×`alto`.
    pub fn nueva(geometria: Geometria, ancho: i32, alto: i32) -> SombraLista {
        let g = geometria.acotada();
        let (ancho, alto) = g.reducida(ancho, alto);
        let e = g.extension;
        let caida: Vec<u8> =
            (0..256u32).map(|v| ((potencia((v << 16) / 255, g.potencia).min(65536) * 255) >> 16) as u8).collect();
        let relleno = g.alrededor();
        let (cw, ch) = (ancho + 2 * relleno, alto + 2 * relleno);
        let mut lienzo = vec![0u8; (cw * ch) as usize];
        let mut aux = Vec::new();
        let caja = Forma::nueva(Rect::nuevo(relleno, relleno, ancho, alto), g.radios, g.exponente);
        // La forma que proyecta (afuera) o el hueco que deja luz (adentro).
        let crece = if g.interior { -e } else { e };
        let movida = Rect::nuevo(relleno + g.x - crece, relleno + g.y - crece, ancho + 2 * crece, alto + 2 * crece);
        let radios = g.radios.map(|r| if r == 0 { 0 } else { (r + crece).max(0) });
        cubrir(&mut lienzo, cw.max(1), &Forma::nueva(movida, radios, g.exponente));
        desenfocar_mascara(&mut lienzo, cw.max(1) as usize, g.desenfoque as usize, &mut aux);
        for (i, v) in lienzo.iter_mut().enumerate() {
            let dentro = caja.cobertura(i as i32 % cw, i as i32 / cw);
            // Afuera se ve alrededor de la caja; adentro, dentro y sin el hueco.
            let (valor, visible) = if g.interior { (255 - *v, dentro) } else { (*v, 255 - dentro) };
            *v = (u32::from(caida[usize::from(valor)]) * visible / 255) as u8;
        }
        let mascara = if g.interior {
            let mut recorte = Vec::with_capacity((ancho * alto) as usize);
            for y in 0..alto {
                let i = ((relleno + y) * cw + relleno) as usize;
                recorte.extend_from_slice(&lienzo[i..i + ancho as usize]);
            }
            recorte
        } else {
            lienzo
        };
        SombraLista { geometria: g, ancho, alto, mascara }
    }

    pub fn tamano(&self) -> (i32, i32) {
        (self.ancho, self.alto)
    }

    /// Pinta la sombra de `r`, que ha de tener el tamaño reducido de esta.
    pub fn pintar(&self, l: &mut Lienzo<'_>, r: Rect, color: u32) {
        if color >> 24 != 0 {
            self.pintar_con(l, r, &Tinta::Color(color), 255);
        }
    }

    /// Como `pintar`, con cualquier tinta y con su alfa por `parte` (0 a 255).
    pub fn pintar_con(&self, l: &mut Lienzo<'_>, r: Rect, tinta: &Tinta<'_>, parte: u32) {
        if r.vacio() || parte == 0 || self.mascara.is_empty() {
            return;
        }
        let m = self.geometria.margen();
        let borde = m + self.geometria.borde();
        let (mw, mh) = (self.ancho + 2 * m, self.alto + 2 * m);
        let todo = Rect::nuevo(r.x - m, r.y - m, r.ancho + 2 * m, r.alto + 2 * m);
        // Esquinas tal cual y lo del medio repetido.
        let situar = |v: i32, largo: i32, lado: i32| {
            if largo <= lado {
                v.min(lado - 1)
            } else if v < borde {
                v
            } else if v >= largo - borde {
                v - (largo - lado)
            } else {
                borde
            }
        };
        let visto = todo.cruzar(&l.recorte());
        for y in visto.y..visto.abajo() {
            let fila = (situar(y - todo.y, todo.alto, mh) * mw) as usize;
            let Some(fila) = self.mascara.get(fila..fila + mw as usize) else { continue };
            let Some((x0, p)) = l.renglon(y, visto.x, visto.ancho) else { continue };
            let largo = p.len() as i32;
            let (a, b) = if todo.ancho > mw {
                let a = (todo.x + borde - x0).clamp(0, largo);
                (a, (todo.derecha() - borde - x0).clamp(a, largo))
            } else {
                (largo, largo)
            };
            for (desde, hasta) in [(0, a), (b, largo)] {
                if hasta <= desde {
                    continue;
                }
                // Cada orilla es un trozo seguido de la máscara.
                let i = situar(x0 + desde - todo.x, todo.ancho, mw) as usize;
                let n = (hasta - desde) as usize;
                if todo.ancho >= mw && i + n <= fila.len() {
                    tapado(&mut p[desde as usize..hasta as usize], &fila[i..i + n], tinta, x0 + desde, y, parte);
                    continue;
                }
                for i in desde..hasta {
                    let v = fila[situar(x0 + i - todo.x, todo.ancho, mw) as usize];
                    tapado(&mut p[i as usize..=i as usize], &[v], tinta, x0 + i, y, parte);
                }
            }
            if b > a && fila[borde as usize] != 0 {
                let v = u32::from(fila[borde as usize]) * parte.min(255) / 255;
                tinta.tramo(&mut p[a as usize..b as usize], x0 + a, y, v);
            }
        }
    }
}
