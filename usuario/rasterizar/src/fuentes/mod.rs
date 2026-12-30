//! Las letras: los formatos de fuente que se leen de los documentos y, para las que
//! no vienen incrustadas, la tipografía de mapa de bits del sistema.

pub mod cff;
pub mod tablas;
pub mod truetype;
pub mod type1;
pub mod variacion;

use crate::camino::{Camino, Matriz};
use tablas::{ANCHOS, GLIFOS};

/// El carácter de un nombre de glifo: la lista de Adobe y las formas `uniXXXX` y
/// `uXXXXX`.
pub fn unicode_de_nombre(nombre: &str) -> Option<u32> {
    let base = nombre.split('.').next().unwrap_or(nombre);
    if base.is_empty() {
        return None;
    }
    if let Ok(k) = GLIFOS.binary_search_by(|(n, _)| (*n).cmp(base)) {
        return Some(u32::from(GLIFOS[k].1));
    }
    let hex = |s: &str| u32::from_str_radix(s, 16).ok();
    if let Some(r) = base.strip_prefix("uni") {
        return r.get(..4).and_then(hex);
    }
    base.strip_prefix('u').filter(|r| (4..=6).contains(&r.len())).and_then(hex)
}

pub fn nombre_de_unicode(c: u32) -> Option<&'static str> {
    GLIFOS.iter().find(|(_, u)| u32::from(*u) == c).map(|(n, _)| *n)
}

/// Las fuentes de siempre que un PDF puede usar sin incrustar.
#[derive(Clone, Copy, Debug, Default)]
pub struct Estilo {
    pub fija: bool,
    pub serifa: bool,
    pub negrita: bool,
    pub cursiva: bool,
}

impl Estilo {
    /// Por el nombre de la fuente (`Times-BoldItalic`, `Arial,Bold`…).
    pub fn de_nombre(nombre: &str) -> Estilo {
        let n = nombre.to_ascii_lowercase();
        let tiene = |s: &str| n.contains(s);
        Estilo {
            fija: tiene("courier") || tiene("mono") || tiene("consol"),
            serifa: (tiene("times") || tiene("serif") || tiene("roman") || tiene("georgia") || tiene("garamond"))
                && !tiene("sans"),
            negrita: tiene("bold") || tiene("black") || tiene("heavy"),
            cursiva: tiene("italic") || tiene("oblique"),
        }
    }

    /// El avance (en milésimas) del glifo en la fuente estándar que le toca.
    pub fn avance(&self, nombre: &str) -> f64 {
        if self.fija {
            return 600.0;
        }
        let k = match (self.serifa, self.negrita, self.cursiva) {
            (false, false, _) => 0,
            (false, true, _) => 1,
            (true, false, false) => 2,
            (true, true, false) => 3,
            (true, false, true) => 4,
            (true, true, true) => 5,
        };
        ANCHOS
            .binary_search_by(|(n, _)| (*n).cmp(nombre))
            .ok()
            .map(|i| ANCHOS[i].1[k])
            .filter(|&w| w > 0)
            .map_or(500.0, f64::from)
    }
}

/// Un carácter con la tipografía del sistema, de `ancho` cuadratines de avance,
/// llevado por `m` (cuadratines, con la línea base en y = 0 e y hacia arriba).
pub fn del_sistema(c: char, ancho: f64, estilo: Estilo, m: &Matriz, camino: &mut Camino) {
    if c == ' ' || c == '\u{a0}' {
        return;
    }
    let glifo = comun::fuente::glifo(c);
    let usadas = glifo.iter().fold(0u8, |a, &b| a | b);
    if usadas == 0 {
        return;
    }
    let primera = usadas.leading_zeros();
    let ultima = 7 - usadas.trailing_zeros();
    let columnas = f64::from(ultima - primera + 1);
    // Una fila del glifo: las mayúsculas (10 filas) miden 0,7 cuadratines.
    let alto = 0.07;
    let ancho = crate::numeros::absoluto(ancho).max(0.05);
    let paso = (ancho * 0.86 / columnas).min(0.1);
    let izquierda = (ancho - paso * columnas) / 2.0;
    let grosor = if estilo.negrita { paso.max(alto) * 0.7 } else { paso.max(alto) * 0.2 };
    let inclinacion = if estilo.cursiva { 0.2 } else { 0.0 };
    for (fila, &bits) in glifo.iter().enumerate() {
        // La línea base está bajo la fila 12.
        let y = (12.0 - fila as f64) * alto;
        let mut x = primera;
        while x <= ultima {
            if bits & (0x80 >> x) == 0 {
                x += 1;
                continue;
            }
            let desde = x;
            while x <= ultima && bits & (0x80 >> x) != 0 {
                x += 1;
            }
            let x0 = izquierda + f64::from(desde - primera) * paso;
            let x1 = izquierda + f64::from(x - primera) * paso + grosor;
            let sesgo = y * inclinacion;
            let esquinas = [(x0 + sesgo, y), (x1 + sesgo, y), (x1 + sesgo, y + alto * 1.1), (x0 + sesgo, y + alto * 1.1)];
            let p = esquinas.map(|(x, y)| m.aplicar(x, y));
            camino.mover(p[0].0, p[0].1);
            for q in &p[1..] {
                camino.linea(q.0, q.1);
            }
            camino.cerrar();
        }
    }
}
