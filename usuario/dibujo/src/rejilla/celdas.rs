//! Las celdas: cómo se guardan, sus colores y cómo se dibujan.

use alloc::string::String;
use alloc::vec::Vec;

use super::colores::{Tintas, contrastar, mezcla_por_ciento};
use crate::{Lienzo, Rect};

/// Adornos de una `Celda` que el color no dice.
pub mod adorno {
    pub const NEGRITA: u8 = 1 << 0;
    pub const CURSIVA: u8 = 1 << 1;
    pub const SUBRAYADO: u8 = 1 << 2;
    pub const TACHADO: u8 = 1 << 3;
    /// Ocupa también la columna siguiente.
    pub const ANCHA: u8 = 1 << 4;
}

/// El trazo de `Celda::subrayado` (`SGR 4:n`).
pub mod trazo {
    pub const NINGUNO: u8 = 0;
    pub const RECTO: u8 = 1;
    pub const DOBLE: u8 = 2;
    pub const ONDULADO: u8 = 3;
    pub const PUNTOS: u8 = 4;
    pub const RAYAS: u8 = 5;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FormaCursor {
    #[default]
    Bloque,
    Subrayado,
    Barra,
}

/// Un carácter a la vista, con sus colores ARGB ya resueltos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Celda {
    /// `'\0'` en la segunda columna de un carácter ancho.
    pub c: char,
    pub frente: u32,
    pub fondo: u32,
    /// Lo que se combina con él, o `'\0'`.
    pub marca: char,
    pub adornos: u8,
    /// `trazo::*`.
    pub subrayado: u8,
    /// El color del subrayado; 0 = el del texto.
    pub color_subrayado: u32,
    /// El enlace de `OSC 8` (`Rejilla::enlace`); 0 = ninguno.
    pub enlace: u16,
}

/// Los 16 colores ANSI (los de la consola del núcleo).
pub(super) const PALETA: [u32; 16] = [
    0xff00_0000, 0xffaa_0000, 0xff00_aa00, 0xffaa_5500, 0xff00_00aa, 0xffaa_00aa, 0xff00_aaaa, 0xffaa_aaaa,
    0xff55_5555, 0xffff_5555, 0xff55_ff55, 0xffff_ff55, 0xff55_55ff, 0xffff_55ff, 0xff55_ffff, 0xffff_ffff,
];

/// Un color pedido: el de siempre, uno de los 256 o uno directo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Color {
    #[default]
    Propio,
    Indice(u8),
    Directo(u8, u8, u8),
}

impl Color {
    /// Con la paleta que rija.
    pub(super) fn en(self, paleta: &[u32; 256], propio: u32) -> u32 {
        match self {
            Color::Indice(i) => paleta[usize::from(i)],
            c => c.argb(propio),
        }
    }

    /// Con la paleta de fábrica.
    pub(super) fn argb(self, propio: u32) -> u32 {
        let junto = |r: u8, g: u8, b: u8| 0xff00_0000 | u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b);
        match self {
            Color::Propio => propio,
            Color::Indice(i @ 0..16) => PALETA[usize::from(i)],
            Color::Indice(i @ 16..232) => {
                let nivel = |n: u8| if n == 0 { 0 } else { 55 + n * 40 };
                let i = i - 16;
                junto(nivel(i / 36), nivel(i / 6 % 6), nivel(i % 6))
            }
            Color::Indice(i) => {
                let gris = 8 + (i - 232) * 10;
                junto(gris, gris, gris)
            }
            Color::Directo(r, g, b) => junto(r, g, b),
        }
    }
}

pub(super) mod atributo {
    pub const NEGRITA: u16 = 1 << 0;
    pub const TENUE: u16 = 1 << 1;
    pub const CURSIVA: u16 = 1 << 2;
    pub const SUBRAYADO: u16 = 1 << 3;
    pub const INVERTIDA: u16 = 1 << 4;
    pub const OCULTA: u16 = 1 << 5;
    pub const TACHADO: u16 = 1 << 6;
    pub const ANCHA: u16 = 1 << 7;
    pub const CONTINUACION: u16 = 1 << 8;
}

/// Con qué se escribe ahora.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Pluma {
    pub frente: Color,
    pub fondo: Color,
    pub atributos: u16,
    /// `trazo::*`, con `atributo::SUBRAYADO` puesto.
    pub trazo: u8,
    pub color_subrayado: Color,
    pub enlace: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Guardada {
    pub c: char,
    pub marca: char,
    pub pluma: Pluma,
}

pub(super) const VACIA: Guardada = Guardada {
    c: ' ',
    marca: '\0',
    pluma: Pluma { frente: Color::Propio, fondo: Color::Propio, atributos: 0, trazo: 0, color_subrayado: Color::Propio, enlace: 0 },
};

impl Guardada {
    pub(super) fn tiene(&self, a: u16) -> bool {
        self.pluma.atributos & a != 0
    }

    pub(super) fn a_la_vista(&self, t: &Tintas, propio_frente: u32, propio_fondo: u32, inversa: bool) -> Celda {
        let negrita = self.tiene(atributo::NEGRITA);
        let color = match self.pluma.frente {
            Color::Indice(i @ 0..8) if negrita && t.negrita_brillante => Color::Indice(i + 8),
            c => c,
        };
        let (mut frente, mut fondo) = (color.en(&t.paleta, propio_frente), self.pluma.fondo.en(&t.paleta, propio_fondo));
        if self.tiene(atributo::INVERTIDA) != inversa {
            core::mem::swap(&mut frente, &mut fondo);
        }
        if self.tiene(atributo::TENUE) {
            frente = if t.tenue == 50 {
                0xff00_0000 | ((frente & 0x00fe_fefe) >> 1).wrapping_add((fondo & 0x00fe_fefe) >> 1)
            } else {
                mezcla_por_ciento(fondo, frente, t.tenue)
            };
        }
        if t.contraste > 100 {
            frente = contrastar(frente, fondo, t.contraste);
        }
        if self.tiene(atributo::OCULTA) {
            frente = fondo;
        }
        let pares = [
            (atributo::NEGRITA, adorno::NEGRITA),
            (atributo::CURSIVA, adorno::CURSIVA),
            (atributo::SUBRAYADO, adorno::SUBRAYADO),
            (atributo::TACHADO, adorno::TACHADO),
            (atributo::ANCHA, adorno::ANCHA),
        ];
        let adornos = pares.iter().filter(|p| self.tiene(p.0)).fold(0, |a, p| a | p.1);
        let c = if self.tiene(atributo::CONTINUACION) { '\0' } else { self.c };
        let subrayado = if self.tiene(atributo::SUBRAYADO) { self.pluma.trazo.max(trazo::RECTO) } else { trazo::NINGUNO };
        let color_subrayado = match self.pluma.color_subrayado {
            Color::Propio => 0,
            c => c.en(&t.paleta, propio_frente),
        };
        Celda { c, frente, fondo, marca: self.marca, adornos, subrayado, color_subrayado, enlace: self.pluma.enlace }
    }

    /// Su texto, para copiarlo.
    pub(super) fn agregar(&self, s: &mut String) {
        if !self.tiene(atributo::CONTINUACION) {
            s.push(self.c);
            if self.marca != '\0' {
                s.push(self.marca);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Renglon {
    pub celdas: Vec<Guardada>,
    /// Sigue al de arriba porque el texto no cupo en él.
    pub seguido: bool,
    /// Lo que la shell marcó en él con `OSC 133` (`marca::*`).
    pub marca: u8,
}

impl Renglon {
    pub(super) fn medir(&mut self, columnas: u32) {
        self.celdas.resize(columnas as usize, VACIA);
        // Un carácter ancho cortado por el borde se va entero.
        if let Some(u) = self.celdas.last_mut()
            && u.tiene(atributo::ANCHA)
        {
            *u = VACIA;
        }
    }

    /// Lo escrito en las columnas `[desde, hasta)`.
    pub(super) fn texto(&self, desde: u32, hasta: u32) -> String {
        let mut s = String::new();
        for g in self.celdas.iter().take(hasta as usize).skip(desde as usize) {
            g.agregar(&mut s);
        }
        s
    }
}

pub(super) fn renglon(columnas: u32, hueco: Guardada) -> Renglon {
    Renglon { celdas: alloc::vec![hueco; columnas as usize], seguido: false, marca: 0 }
}

/// Dibuja el carácter de una celda y sus adornos con la esquina en (`x`, `y`);
/// el fondo lo pone quien llama.
pub fn pintar_celda(l: &mut Lienzo<'_>, x: i32, y: i32, celda: &Celda, escala: i32) {
    let (w, h) = (8 * escala, 16 * escala);
    let c = if celda.c == '\0' { ' ' } else { celda.c };
    let cursiva = celda.adornos & adorno::CURSIVA != 0;
    let negrita = celda.adornos & adorno::NEGRITA != 0;
    if c != ' ' {
        if cursiva {
            for (fila, bits) in comun::fuente::glifo(c).iter().enumerate() {
                let corrido = (12 - fila as i32) / 4;
                for col in 0..8i32 {
                    if bits & (0x80 >> col) != 0 {
                        let ancho = if negrita { 2 * escala } else { escala };
                        l.llenar(Rect::nuevo(x + (col + corrido) * escala, y + fila as i32 * escala, ancho, escala), celda.frente);
                    }
                }
            }
        } else {
            l.caracter(x, y, c, escala, celda.frente);
            if negrita {
                l.caracter(x + 1, y, c, escala, celda.frente);
            }
        }
    }
    if celda.marca != '\0' && comun::fuente::cubre(celda.marca) {
        l.caracter(x, y, celda.marca, escala, celda.frente);
    }
    let ancho = if celda.adornos & adorno::ANCHA != 0 { 2 * w } else { w };
    if celda.adornos & adorno::SUBRAYADO != 0 {
        let color = if celda.color_subrayado == 0 { celda.frente } else { celda.color_subrayado };
        super::pintado::linea(l, x, y + h - 2 * escala, ancho, escala, celda.subrayado, color, false, false);
    }
    if celda.adornos & adorno::TACHADO != 0 {
        l.llenar(Rect::nuevo(x, y + 8 * escala, ancho, escala), celda.frente);
    }
}
