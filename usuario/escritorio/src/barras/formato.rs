//! Los formatos de los módulos: texto con marcadores `{nombre}` o
//! `{nombre:>N}`, y los recortes por largo.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::modulos::Propio;

/// Los valores con que se llena un formato.
#[derive(Clone, Debug, Default)]
pub struct Marcas(pub Vec<(&'static str, String)>);

impl Marcas {
    pub fn poner(&mut self, nombre: &'static str, valor: impl ToString) {
        self.0.push((nombre, valor.to_string()));
    }

    pub fn dar(&self, nombre: &str) -> Option<&str> {
        self.0.iter().find(|m| m.0 == nombre).map(|m| m.1.as_str())
    }
}

/// Cambia cada marcador por su valor; lo que no se conoce queda como está.
/// `\n` parte el renglón.
pub fn llenar(formato: &str, marcas: &Marcas) -> String {
    let mut salida = String::new();
    let mut resto = formato;
    while let Some(i) = resto.find(['{', '\\']) {
        salida.push_str(&resto[..i]);
        resto = &resto[i..];
        if let Some(r) = resto.strip_prefix("\\n") {
            salida.push('\n');
            resto = r;
            continue;
        }
        let marcador = resto.strip_prefix('{').and_then(|r| r.split_once('}'));
        let puesto = marcador.and_then(|(dentro, sigue)| {
            let (nombre, ancho) = dentro.split_once(':').unwrap_or((dentro, ""));
            Some((alinear(marcas.dar(nombre)?, ancho), sigue))
        });
        match puesto {
            Some((valor, sigue)) => {
                salida.push_str(&valor);
                resto = sigue;
            }
            None => {
                let n = resto.chars().next().map_or(1, char::len_utf8);
                salida.push_str(&resto[..n]);
                resto = &resto[n..];
            }
        }
    }
    salida.push_str(resto);
    salida
}

/// `>3` a la derecha, `<3` a la izquierda, `^3` al centro, `03` con ceros.
fn alinear(valor: &str, como: &str) -> String {
    let (modo, cifras) = match como.chars().next() {
        Some(c @ ('>' | '<' | '^' | '0')) => (c, &como[1..]),
        Some(_) => ('>', como),
        None => return String::from(valor),
    };
    let ancho: usize = cifras.parse().unwrap_or(0).min(256);
    let falta = ancho.saturating_sub(valor.chars().count());
    match modo {
        '<' => format!("{}{}", valor, " ".repeat(falta)),
        '^' => format!("{}{}{}", " ".repeat(falta / 2), valor, " ".repeat(falta - falta / 2)),
        '0' => format!("{}{}", "0".repeat(falta), valor),
        _ => format!("{}{}", " ".repeat(falta), valor),
    }
}

/// Corta a `maximo` caracteres (0 = sin tope) y rellena hasta `minimo`.
pub fn acotar(texto: String, minimo: usize, maximo: usize) -> String {
    let n = texto.chars().count();
    if maximo > 0 && n > maximo {
        let mut t: String = texto.chars().take(maximo.saturating_sub(1)).collect();
        t.push('…');
        return t;
    }
    if n < minimo {
        return format!("{}{}", texto, " ".repeat(minimo - n));
    }
    texto
}

/// Para escribir texto ajeno donde se entienden marcas `<…>`.
pub fn sin_marcas(t: &str) -> String {
    t.chars().map(|c| match c { '<' => '‹', '>' => '›', '\n' | '\r' | '\t' => ' ', c => c }).collect()
}

/// `1.5 GiB`.
pub fn tamano(bytes: u64) -> String {
    let (mut v, mut resto, mut i) = (bytes, 0, 0);
    while v >= 1024 && i < 4 {
        (resto, v, i) = (v % 1024 * 10 / 1024, v / 1024, i + 1);
    }
    if i == 0 { format!("{} B", v) } else { format!("{}.{} {}iB", v, resto, ["K", "M", "G", "T"][i - 1]) }
}

/// `3d 4h`, `4h 05m` o `7m`.
pub fn duracion(segundos: u64) -> String {
    let (d, h, m) = (segundos / 86400, segundos / 3600 % 24, segundos / 60 % 60);
    if d > 0 {
        format!("{}d {}h", d, h)
    } else if h > 0 {
        format!("{}h {:02}m", h, m)
    } else {
        format!("{}m", m)
    }
}

/// Pone en `p` lo que dio una orden: tres renglones (texto, emergente y estado)
/// o un objeto JSON.
pub fn leer_salida(p: &mut Propio, salida: &str, json: bool) {
    let salida = salida.trim_end();
    p.porcentaje = None;
    if json {
        let campos = objeto(salida);
        let dar = |es: &str, en: &str| campos.iter().find(|c| c.0 == es || c.0 == en).map_or("", |c| c.1.as_str());
        p.texto = acotar(sin_marcas(dar("texto", "text")), 0, 512);
        p.emergente = acotar(String::from(dar("emergente", "tooltip")), 0, 2048);
        p.estado = acotar(String::from(dar("estado", "class")), 0, 32);
        p.porcentaje = dar("porcentaje", "percentage").split('.').next().and_then(|n| n.parse::<u32>().ok()).map(|n| n.min(100));
        return;
    }
    let mut renglones = salida.split('\n');
    p.texto = acotar(sin_marcas(renglones.next().unwrap_or("")), 0, 512);
    p.emergente = acotar(String::from(renglones.next().unwrap_or("")), 0, 2048);
    p.estado = acotar(String::from(renglones.next().unwrap_or("")), 0, 32);
}

/// Los pares de un objeto JSON; lo anidado se salta.
fn objeto(texto: &str) -> Vec<(String, String)> {
    let mut letras = texto.chars().peekable();
    let mut pares = Vec::new();
    let mut hondo = 0u32;
    let mut clave: Option<String> = None;
    let mut es_valor = false;
    while let Some(c) = letras.next() {
        match c {
            '{' | '[' => (hondo, es_valor) = (hondo.saturating_add(1), false),
            '}' | ']' => hondo = hondo.saturating_sub(1),
            ':' => es_valor = true,
            ',' => (es_valor, clave) = (false, None),
            c if c.is_whitespace() => {}
            c => {
                let mut t = String::new();
                if c == '"' {
                    while let Some(c) = letras.next() {
                        match c {
                            '"' => break,
                            '\\' => match letras.next() {
                                Some('n') => t.push('\n'),
                                Some('t' | 'r') => t.push(' '),
                                Some('u') => {
                                    let hex: String = (0..4).filter_map(|_| letras.next()).collect();
                                    t.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                                }
                                Some(o) => t.push(o),
                                None => break,
                            },
                            c => t.push(c),
                        }
                    }
                } else {
                    t.push(c);
                    while let Some(&c) = letras.peek() {
                        if matches!(c, ',' | '}' | ']') || c.is_whitespace() {
                            break;
                        }
                        t.push(c);
                        letras.next();
                    }
                }
                if hondo != 1 {
                    continue;
                }
                if !es_valor {
                    clave = Some(t);
                } else if let Some(k) = clave.take()
                    && pares.len() < 16
                {
                    pares.push((k, t));
                }
            }
        }
    }
    pares
}
