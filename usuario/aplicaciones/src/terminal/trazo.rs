//! La letra de la terminal: las medidas de la celda y quien la dibuja. Sin
//! letra ni tamaño escritos es la de puntos, como siempre.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use aspecto::Recursos;
use dibujo::rejilla::{Celda, Metrica, Trazador, pintar_renglon};
use dibujo::{Lienzo, Rect};

use super::config::Letras;

type Cargada = Rc<RefCell<letras::Letra>>;

struct Trazado {
    /// Normal, negrita, cursiva y negrita cursiva.
    estilos: [Cargada; 4],
    simbolos: Vec<(u32, u32, Cargada)>,
}

pub struct Tipografia {
    pub metrica: Metrica,
    /// `None`: la de puntos.
    trazado: Option<Trazado>,
    cajas_exactas: bool,
    pub cortar_en_cursor: bool,
    /// Para no pedir memoria en cada renglón.
    taller: Vec<Celda>,
}

impl Trazador for Trazado {
    fn celdas(&mut self, l: &mut Lienzo<'_>, x: i32, y: i32, ancho: i32, alto: i32, texto: &str, color: u32, negrita: bool, cursiva: bool) {
        let cual = usize::from(negrita) + 2 * usize::from(cursiva);
        let suyo = |c: char| {
            let n = u32::from(c);
            self.simbolos.iter().position(|s| n >= s.0 && n <= s.1)
        };
        if self.simbolos.is_empty() || !texto.chars().any(|c| suyo(c).is_some()) {
            self.estilos[cual].borrow_mut().dibujar_celdas(l, x, y, ancho, alto, texto, color);
            return;
        }
        // Un tramo por cada letra: (byte y columna donde empieza, cuál).
        let (mut desde, mut inicio) = (0, 0);
        let mut de = texto.chars().next().and_then(suyo);
        let mut poner = |estilos: &[Cargada; 4], simbolos: &[(u32, u32, Cargada)], k: Option<usize>, col: i32, t: &str| {
            let letra = k.map_or(&estilos[cual], |k| &simbolos[k].2);
            letra.borrow_mut().dibujar_celdas(l, x + col * ancho, y, ancho, alto, t, color);
        };
        for (columna, (b, c)) in texto.char_indices().enumerate() {
            let ahora = if c == '\0' { de } else { suyo(c) };
            if ahora != de {
                if b > desde {
                    poner(&self.estilos, &self.simbolos, de, inicio, &texto[desde..b]);
                }
                (desde, inicio, de) = (b, columna as i32, ahora);
            }
        }
        poner(&self.estilos, &self.simbolos, de, inicio, &texto[desde..]);
    }
}

impl Tipografia {
    /// `escala` en centésimas; `aumento`, los puntos que se suman al tamaño.
    pub fn nueva(c: &Letras, escala: i32, aumento: i32, recursos: &mut Recursos) -> Tipografia {
        let e = (escala / 100).clamp(1, 8);
        let px = |n: i32| (i64::from(n) * i64::from(escala) / 100) as i32;
        let propias = c.familias.iter().any(|f| !f.is_empty()) || c.tamano != 0 || aumento != 0 || escala % 100 != 0;
        let trazado = propias.then(|| {
            let tamano = (if c.tamano == 0 { 16 } else { c.tamano } + aumento).clamp(4, 512);
            let normal = if c.familias[0].is_empty() { alloc::vec![String::from("puntos")] } else { c.familias[0].clone() };
            let pedido = |familias: Vec<String>, negrita: bool, cursiva: bool| letras::Pedido {
                familias,
                tamano: tamano * escala,
                peso: if negrita { 700 } else { 400 },
                cursiva,
                espaciado: 0,
                ligaduras: c.ligaduras,
                rasgos: c.rasgos.clone(),
            };
            let de = |i: usize| if c.familias[i].is_empty() { normal.clone() } else { c.familias[i].clone() };
            let estilos = [
                recursos.letra(&pedido(normal.clone(), false, false)),
                recursos.letra(&pedido(de(1), true, false)),
                recursos.letra(&pedido(de(2), false, true)),
                recursos.letra(&pedido(de(3), true, true)),
            ];
            let simbolos = c
                .simbolos
                .iter()
                .map(|(a, b, f)| (*a, *b, recursos.letra(&pedido(alloc::vec![f.clone()], false, false))))
                .collect();
            Trazado { estilos, simbolos }
        });
        let (ancho, alto, subida) = match &trazado {
            Some(t) => {
                let l = t.estilos[0].borrow();
                (l.avance_celda().max(1), l.alto().max(1), l.subida())
            }
            None => (8 * e, 16 * e, 12 * e),
        };
        let mut m = Metrica::de_puntos(e);
        m.ancho = (ancho * c.ancho_celda / 100).max(1);
        m.alto = (alto * c.alto_renglon / 100).max(1);
        m.base = (m.alto - alto) / 2 + px(c.linea_base);
        if trazado.is_some() {
            // La de puntos se centra sola en la celda.
            m.subrayado = subida + 2 * e;
            m.tachado = subida * 2 / 3;
        } else {
            m.base = px(c.linea_base);
        }
        let centrado = (m.alto - alto) / 2;
        m.subrayado = (m.subrayado + centrado + px(c.subrayado_lugar)).clamp(0, m.alto - 1);
        m.tachado = (m.tachado + centrado + px(c.tachado_lugar)).clamp(0, m.alto - 1);
        if c.subrayado_grosor > 0 {
            m.grosor = px(c.subrayado_grosor).max(1);
        }
        m.huecos = px(c.huecos);
        (m.ondulado_grueso, m.ondulado_denso) = (c.ondulado_grueso, c.ondulado_denso);
        Tipografia { metrica: m, trazado, cajas_exactas: c.cajas_exactas, cortar_en_cursor: !c.ligaduras_en_cursor, taller: Vec::new() }
    }

    /// El texto de un renglón ya con sus fondos puestos.
    pub fn renglon(&mut self, l: &mut Lienzo<'_>, x: i32, y: i32, celdas: &[Celda], cursor: Option<usize>) {
        let m = self.metrica;
        let cortar = cursor.filter(|_| self.cortar_en_cursor);
        match &mut self.trazado {
            Some(t) => pintar_renglon(l, x, y, celdas, &m, Some(t), cortar),
            None if self.cajas_exactas && celdas.iter().any(|c| letras::es_de_celda(c.c)) => {
                self.taller.clear();
                self.taller.extend(celdas.iter().map(|c| if letras::es_de_celda(c.c) { Celda { c: ' ', ..*c } } else { *c }));
                pintar_renglon(l, x, y, &self.taller, &m, None, cortar);
                for (i, c) in celdas.iter().enumerate() {
                    if letras::es_de_celda(c.c) {
                        letras::dibujar_de_celda(l, Rect::nuevo(x + i as i32 * m.ancho, y, m.ancho, m.alto), c.c, c.frente);
                    }
                }
            }
            None => pintar_renglon(l, x, y, celdas, &m, None, cortar),
        }
    }
}
