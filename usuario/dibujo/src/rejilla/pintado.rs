//! Cómo se pinta un renglón, para la consola del escritorio y la ventana de
//! terminal: con la letra de puntos o con la que dé quien llama, y sus
//! subrayados y tachados.

use alloc::string::String;

use super::celdas::{Celda, adorno, pintar_celda, trazo};
use crate::{Lienzo, Rect};

/// Quien sabe dibujar texto con otra letra que la de puntos.
pub trait Trazador {
    /// Cada carácter de `texto` ocupa una celda de `ancho`×`alto` desde (x, y);
    /// `\0` es la continuación de uno ancho.
    #[allow(clippy::too_many_arguments)]
    fn celdas(&mut self, l: &mut Lienzo<'_>, x: i32, y: i32, ancho: i32, alto: i32, texto: &str, color: u32, negrita: bool, cursiva: bool);
    /// Si ese carácter lo dibuja ella misma al tamaño de la celda.
    fn es_de_caja(&self, _c: char) -> bool {
        false
    }
}

/// Las medidas de una celda y de sus líneas, en píxeles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrica {
    pub ancho: i32,
    pub alto: i32,
    /// Escala de la letra de puntos.
    pub escala: i32,
    /// Desde arriba de la celda.
    pub subrayado: i32,
    pub tachado: i32,
    pub grosor: i32,
    /// Píxeles que el subrayado se aparta de lo escrito (0 = no se aparta).
    pub huecos: i32,
    pub ondulado_grueso: bool,
    pub ondulado_denso: bool,
    /// Cuánto se corre el texto hacia abajo.
    pub base: i32,
}

impl Metrica {
    /// La celda de siempre: 8×16 por la escala.
    pub fn de_puntos(escala: i32) -> Metrica {
        Metrica {
            ancho: 8 * escala,
            alto: 16 * escala,
            escala,
            subrayado: 14 * escala,
            tachado: 8 * escala,
            grosor: escala,
            huecos: 0,
            ondulado_grueso: false,
            ondulado_denso: false,
            base: 0,
        }
    }
}

/// Una línea de `largo` con su esquina en (x, y).
#[allow(clippy::too_many_arguments)]
pub fn linea(l: &mut Lienzo<'_>, x: i32, y: i32, largo: i32, grosor: i32, clase: u8, color: u32, grueso: bool, denso: bool) {
    let g = grosor.max(1);
    match clase {
        trazo::DOBLE => {
            l.llenar(Rect::nuevo(x, y - g, largo, g), color);
            l.llenar(Rect::nuevo(x, y + g, largo, g), color);
        }
        trazo::ONDULADO => {
            // Triángulos: la fase va con la columna para que una celda siga a otra.
            let periodo = if denso { 4 * g } else { 8 * g };
            let alto = 2 * g;
            let t = if grueso { 2 * g } else { g };
            for i in 0..largo {
                let f = (x + i).rem_euclid(periodo);
                let subida = if f < periodo / 2 { f } else { periodo - f };
                let dy = subida * alto / (periodo / 2).max(1);
                l.llenar(Rect::nuevo(x + i, y - g + dy, 1, t), color);
            }
        }
        trazo::PUNTOS | trazo::RAYAS => {
            let (lleno, periodo) = if clase == trazo::PUNTOS { (g, 2 * g) } else { (4 * g, 6 * g) };
            for i in 0..largo {
                if (x + i).rem_euclid(periodo) < lleno {
                    l.llenar(Rect::nuevo(x + i, y, 1, g), color);
                }
            }
        }
        _ => l.llenar(Rect::nuevo(x, y, largo, g), color),
    }
}

/// El subrayado de una celda, apartándose de los trazos ya escritos si se pide.
fn subrayar(l: &mut Lienzo<'_>, x: i32, y: i32, ancho: i32, celda: &Celda, m: &Metrica) {
    let color = if celda.color_subrayado == 0 { celda.frente } else { celda.color_subrayado };
    let en = y + m.subrayado;
    let clase = celda.subrayado.max(trazo::RECTO);
    if m.huecos <= 0 {
        return linea(l, x, en, ancho, m.grosor, clase, color, m.ondulado_grueso, m.ondulado_denso);
    }
    let escrito = |l: &mut Lienzo<'_>, px: i32| {
        (en - 1..en + m.grosor + 1).any(|py| l.renglon(py, px, 1).is_some_and(|(_, p)| p[0] == celda.frente))
    };
    let mut desde = x;
    for i in 0..=ancho {
        let corta = i == ancho || (i - m.huecos..=i + m.huecos).any(|j| j >= 0 && j < ancho && escrito(l, x + j));
        if corta {
            if x + i > desde {
                linea(l, desde, en, x + i - desde, m.grosor, clase, color, m.ondulado_grueso, m.ondulado_denso);
            }
            desde = x + i + 1;
        }
    }
}

/// El texto y las líneas de un renglón con la esquina en (x, y); los fondos los
/// pone quien llama. `cortar` es la columna donde no se ligan letras.
pub fn pintar_renglon(
    l: &mut Lienzo<'_>,
    x: i32,
    y: i32,
    celdas: &[Celda],
    m: &Metrica,
    letras: Option<&mut dyn Trazador>,
    cortar: Option<usize>,
) {
    let ancha = |c: &Celda| if c.adornos & adorno::ANCHA != 0 { 2 } else { 1 };
    match letras {
        None => {
            // La de puntos, en su celda de siempre, centrada en la pedida.
            let dx = (m.ancho - 8 * m.escala) / 2;
            let dy = (m.alto - 16 * m.escala) / 2 + m.base;
            for (i, c) in celdas.iter().enumerate() {
                let solo = Celda { adornos: c.adornos & !(adorno::SUBRAYADO | adorno::TACHADO), ..*c };
                pintar_celda(l, x + i as i32 * m.ancho + dx, y + dy, &solo, m.escala);
            }
        }
        Some(t) => {
            let estilo = |c: &Celda| (c.frente, c.adornos & (adorno::NEGRITA | adorno::CURSIVA));
            let mut i = 0;
            let mut texto = String::new();
            while i < celdas.len() {
                let de = estilo(&celdas[i]);
                let mut j = i;
                texto.clear();
                while j < celdas.len() && (estilo(&celdas[j]) == de || celdas[j].c == '\0') {
                    if j > i && cortar.is_some_and(|k| j == k || j == k + 1) {
                        break;
                    }
                    texto.push(celdas[j].c);
                    j += 1;
                }
                if texto.chars().any(|c| c != ' ' && c != '\0') {
                    let (negrita, cursiva) = (de.1 & adorno::NEGRITA != 0, de.1 & adorno::CURSIVA != 0);
                    t.celdas(l, x + i as i32 * m.ancho, y + m.base, m.ancho, m.alto, &texto, de.0, negrita, cursiva);
                }
                // Lo que se combina con un carácter va encima de su celda.
                for (k, c) in celdas.iter().enumerate().take(j).skip(i) {
                    if c.marca != '\0' {
                        let mut b = [0u8; 4];
                        let (negrita, cursiva) = (de.1 & adorno::NEGRITA != 0, de.1 & adorno::CURSIVA != 0);
                        let marca = c.marca.encode_utf8(&mut b);
                        t.celdas(l, x + k as i32 * m.ancho, y + m.base, m.ancho, m.alto, marca, c.frente, negrita, cursiva);
                    }
                }
                i = j.max(i + 1);
            }
        }
    }
    for (i, c) in celdas.iter().enumerate() {
        if c.adornos & (adorno::SUBRAYADO | adorno::TACHADO) == 0 || c.c == '\0' {
            continue;
        }
        let (cx, ancho) = (x + i as i32 * m.ancho, ancha(c) * m.ancho);
        if c.adornos & adorno::SUBRAYADO != 0 {
            subrayar(l, cx, y, ancho, c, m);
        }
        if c.adornos & adorno::TACHADO != 0 {
            l.llenar(Rect::nuevo(cx, y + m.tachado, ancho, m.grosor.max(1)), c.frente);
        }
    }
}
