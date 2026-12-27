//! Lo que hace falta de XML para los teclados de CLDR: elementos y atributos.

use crate::R;

pub struct Elemento {
    pub nombre: String,
    atributos: Vec<(String, String)>,
    pub hijos: Vec<Elemento>,
}

impl Elemento {
    pub fn atributo(&self, nombre: &str) -> Option<&str> {
        self.atributos.iter().find(|a| a.0 == nombre).map(|a| a.1.as_str())
    }

    pub fn de<'a>(&'a self, nombre: &'a str) -> impl Iterator<Item = &'a Elemento> {
        self.hijos.iter().filter(move |h| h.nombre == nombre)
    }
}

fn entidades(t: &str) -> R<String> {
    let mut a = String::new();
    let mut resto = t;
    while let Some((antes, despues)) = resto.split_once('&') {
        a.push_str(antes);
        let (e, sigue) = despues.split_once(';').ok_or("entidad de XML sin cerrar")?;
        let numero = |n: &str, base| u32::from_str_radix(n, base).ok().and_then(char::from_u32);
        a.push(match e {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => match e.strip_prefix("#x") {
                Some(n) => numero(n, 16),
                None => e.strip_prefix('#').and_then(|n| numero(n, 10)),
            }
            .ok_or_else(|| format!("entidad de XML desconocida: {e}"))?,
        });
        resto = sigue;
    }
    a.push_str(resto);
    Ok(a)
}

/// El contenido de una etiqueta: su nombre y sus atributos.
fn etiqueta(t: &str) -> R<Elemento> {
    let fin = t.find(char::is_whitespace).unwrap_or(t.len());
    let mut e = Elemento { nombre: t[..fin].to_string(), atributos: Vec::new(), hijos: Vec::new() };
    let mut resto = t[fin..].trim_start();
    while !resto.is_empty() {
        let (nombre, despues) = resto.split_once('=').ok_or("atributo de XML sin valor")?;
        let despues = despues.trim_start();
        let comilla = despues.chars().next().filter(|c| matches!(c, '"' | '\'')).ok_or("atributo de XML sin comillas")?;
        let (valor, sigue) = despues[1..].split_once(comilla).ok_or("atributo de XML sin cerrar")?;
        e.atributos.push((nombre.trim().to_string(), entidades(&valor.replace(['\t', '\n'], " "))?));
        resto = sigue.trim_start();
    }
    Ok(e)
}

/// Donde acaba la etiqueta que empieza en `t`, saltando lo que va entre comillas.
fn cierre(t: &str) -> Option<usize> {
    let mut comilla = None;
    for (i, c) in t.char_indices() {
        match comilla {
            Some(q) if c == q => comilla = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => comilla = Some(c),
            None if c == '>' => return Some(i),
            None => {}
        }
    }
    None
}

pub fn raiz(texto: &str) -> R<Elemento> {
    let mut pila: Vec<Elemento> = Vec::new();
    let mut resto = texto;
    while let Some(i) = resto.find('<') {
        resto = &resto[i + 1..];
        if let Some(c) = resto.strip_prefix("!--") {
            resto = c.split_once("-->").ok_or("comentario de XML sin cerrar")?.1;
            continue;
        }
        let fin = cierre(resto).ok_or("etiqueta de XML sin cerrar")?;
        let (dentro, sigue) = (&resto[..fin], &resto[fin + 1..]);
        resto = sigue;
        if dentro.starts_with('?') || dentro.starts_with('!') {
            continue;
        }
        let terminado = if dentro.starts_with('/') {
            pila.pop().ok_or("XML con un cierre de más")?
        } else if let Some(solo) = dentro.strip_suffix('/') {
            etiqueta(solo.trim_end())?
        } else {
            pila.push(etiqueta(dentro.trim_end())?);
            continue;
        };
        match pila.last_mut() {
            Some(p) => p.hijos.push(terminado),
            None => return Ok(terminado),
        }
    }
    Err("XML sin elemento raíz completo".into())
}
