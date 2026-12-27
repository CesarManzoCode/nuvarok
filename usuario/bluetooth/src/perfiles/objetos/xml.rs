//! Lo poco de XML de los listados de OBEX: sacar los atributos de cada
//! elemento y escribirlos.

use alloc::string::String;
use alloc::vec::Vec;

pub fn escapar(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    for c in t.chars() {
        match c {
            '&' => s.push_str("&amp;"),
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            '"' => s.push_str("&quot;"),
            '\'' => s.push_str("&apos;"),
            _ => s.push(c),
        }
    }
    s
}

fn desescapar(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    let mut resto = t;
    while let Some(i) = resto.find('&') {
        s.push_str(&resto[..i]);
        resto = &resto[i..];
        let tabla = [("&amp;", '&'), ("&lt;", '<'), ("&gt;", '>'), ("&quot;", '"'), ("&apos;", '\'')];
        match tabla.iter().find(|(e, _)| resto.starts_with(e)) {
            Some((e, c)) => {
                s.push(*c);
                resto = &resto[e.len()..];
            }
            None => {
                s.push('&');
                resto = &resto[1..];
            }
        }
    }
    s.push_str(resto);
    s
}

/// Los elementos con ese nombre: sus atributos `(nombre, valor)`.
pub fn elementos<'a>(texto: &'a str, nombre: &'a str) -> impl Iterator<Item = Vec<(&'a str, String)>> + 'a {
    texto.split('<').filter_map(move |e| {
        let mut resto = e.strip_prefix(nombre)?;
        if !resto.starts_with(|c: char| c.is_whitespace() || c == '/' || c == '>') {
            return None;
        }
        let mut atributos = Vec::new();
        while let Some(igual) = resto.find('=') {
            let clave = resto[..igual].trim();
            let valor = resto[igual + 1..].trim_start();
            let Some(comilla) = valor.chars().next().filter(|&c| c == '"' || c == '\'') else { break };
            let valor = &valor[1..];
            let Some(fin) = valor.find(comilla) else { break };
            atributos.push((clave, desescapar(&valor[..fin])));
            resto = &valor[fin + 1..];
        }
        Some(atributos)
    })
}

pub fn atributo<'a>(a: &'a [(&str, String)], nombre: &str) -> &'a str {
    a.iter().find(|(n, _)| *n == nombre).map_or("", |(_, v)| v.as_str())
}
