//! Qué se completa con el tabulador.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, PartialEq, Eq)]
pub struct Sitio {
    /// Desde qué carácter del renglón empieza la palabra bajo el cursor.
    pub desde: usize,
    /// La palabra ya sin comillas ni `\`.
    pub palabra: String,
    /// Está donde va el nombre de una orden.
    pub es_orden: bool,
    /// La comilla que quedó abierta.
    pub comilla: Option<char>,
}

pub fn sitio(antes: &[char]) -> Sitio {
    let mut s = Sitio { desde: 0, palabra: String::new(), es_orden: true, comilla: None };
    // Palabras completas de la orden en curso.
    let (mut hay, mut palabras, mut escapa) = (false, 0, false);
    for (i, &c) in antes.iter().enumerate() {
        if escapa {
            s.palabra.push(c);
            escapa = false;
        } else if let Some(q) = s.comilla {
            if c == q {
                s.comilla = None;
            } else {
                s.palabra.push(c);
            }
        } else if matches!(c, ' ' | '\t' | ';' | '|' | '&' | '<' | '>') {
            if hay {
                palabras += 1;
                hay = false;
                s.palabra.clear();
            }
            if matches!(c, ';' | '|' | '&') {
                palabras = 0;
            } else if matches!(c, '<' | '>') {
                palabras = palabras.max(1);
            }
            s.desde = i + 1;
        } else {
            hay = true;
            match c {
                '\\' => escapa = true,
                '\'' | '"' => s.comilla = Some(c),
                c => s.palabra.push(c),
            }
        }
    }
    s.es_orden = palabras == 0;
    s
}

/// Lo que comparten al principio.
pub fn comun(candidatos: &[String]) -> String {
    let Some(primero) = candidatos.first() else { return String::new() };
    let mut largo = primero.len();
    for c in &candidatos[1..] {
        largo = primero.char_indices().zip(c.chars()).take_while(|((i, a), b)| *i < largo && a == b).map(|((i, a), _)| i + a.len_utf8()).last().unwrap_or(0);
    }
    String::from(&primero[..largo])
}

/// Para que lo completado se lea como una sola palabra.
pub fn escapar(texto: &str, comilla: Option<char>) -> String {
    let mut s = String::new();
    if let Some(q) = comilla {
        s.push(q);
        s.push_str(texto);
        return s;
    }
    for c in texto.chars() {
        if matches!(c, ' ' | '\t' | ';' | '|' | '&' | '<' | '>' | '\\' | '\'' | '"' | '$' | '*' | '?' | '#') {
            s.push('\\');
        }
        s.push(c);
    }
    s
}

/// Los de `nombres` que empiezan por `prefijo`, ordenados y sin repetir.
pub fn candidatos<S: AsRef<str>>(nombres: &[S], prefijo: &str) -> Vec<String> {
    let mut v: Vec<String> = nombres.iter().map(AsRef::as_ref).filter(|n| n.starts_with(prefijo)).map(String::from).collect();
    v.sort();
    v.dedup();
    v
}
