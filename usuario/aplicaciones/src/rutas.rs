//! Rutas, orden de la lista de archivos y cómo se dicen tamaños y fechas.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

use biblioteca::tiempo::FechaHora;

/// La ruta absoluta y sin `.`, `..` ni barras de más; lo relativo parte de `base`.
pub fn normalizar(base: &str, ruta: &str) -> String {
    let mut partes: Vec<&str> = Vec::new();
    let base = if ruta.starts_with('/') { "" } else { base };
    for p in base.split('/').chain(ruta.split('/')) {
        match p {
            "" | "." => {}
            ".." => drop(partes.pop()),
            otro => partes.push(otro),
        }
    }
    format!("/{}", partes.join("/"))
}

pub fn unir(directorio: &str, nombre: &str) -> String {
    format!("{}/{}", directorio.trim_end_matches('/'), nombre)
}

pub fn padre(ruta: &str) -> String {
    match ruta.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => String::from("/"),
        Some((p, _)) => String::from(p),
    }
}

pub fn nombre(ruta: &str) -> &str {
    ruta.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// Si `ruta` es `directorio` o está dentro.
pub fn dentro(ruta: &str, directorio: &str) -> bool {
    ruta.strip_prefix(directorio.trim_end_matches('/')).is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

/// Un nombre para la copia que no pise a ninguno de los que `existe` dice.
pub fn nombre_libre(nombre: &str, existe: impl Fn(&str) -> bool) -> String {
    if !existe(nombre) {
        return String::from(nombre);
    }
    let (raiz, extension) = match nombre.rfind('.') {
        Some(i) if i > 0 => nombre.split_at(i),
        _ => (nombre, ""),
    };
    let mut n = 1u32;
    loop {
        let s = if n == 1 {
            format!("{} (copia){}", raiz, extension)
        } else {
            format!("{} (copia {}){}", raiz, n, extension)
        };
        if !existe(&s) {
            return s;
        }
        n += 1;
    }
}

/// Los directorios primero; después por nombre sin distinguir mayúsculas, con
/// los números por su valor (`a2` antes que `a10`).
pub fn comparar(a_es_directorio: bool, a: &str, b_es_directorio: bool, b: &str) -> Ordering {
    b_es_directorio.cmp(&a_es_directorio).then_with(|| natural(a, b)).then_with(|| a.cmp(b))
}

fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let numero = |i: &mut core::iter::Peekable<core::str::Chars<'_>>| {
                    let mut s = String::new();
                    while let Some(c) = i.next_if(char::is_ascii_digit) {
                        if !(s.is_empty() && c == '0') {
                            s.push(c);
                        }
                    }
                    s
                };
                let (m, n) = (numero(&mut a), numero(&mut b));
                match m.len().cmp(&n.len()).then_with(|| m.cmp(&n)) {
                    Ordering::Equal => {}
                    otro => return otro,
                }
            }
            (Some(x), Some(y)) => {
                match x.to_lowercase().cmp(y.to_lowercase()) {
                    Ordering::Equal => {}
                    otro => return otro,
                }
                a.next();
                b.next();
            }
        }
    }
}

pub fn tamano(bytes: u64) -> String {
    const UNIDADES: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{} B", bytes);
    }
    let (mut divisor, mut i) = (1024u64, 0);
    while i + 1 < UNIDADES.len() && bytes / divisor >= 1024 {
        divisor *= 1024;
        i += 1;
    }
    let decimas = u128::from(bytes) * 10 / u128::from(divisor);
    format!("{}.{} {}", decimas / 10, decimas % 10, UNIDADES[i])
}

/// Los minutos de una zona como `-06:00`; 0 si no se entiende.
pub fn zona(texto: &str) -> i64 {
    let (signo, resto) = match texto.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, texto.strip_prefix('+').unwrap_or(texto)),
    };
    let (h, m) = resto.split_once(':').unwrap_or((resto, "0"));
    match (h.parse::<i64>(), m.parse::<i64>()) {
        (Ok(h), Ok(m)) if h.abs() <= 24 && m.abs() < 60 => signo * (h * 60 + m),
        _ => 0,
    }
}

pub fn fecha(segundos: i64, zona_minutos: i64) -> String {
    let f = FechaHora::desde_ns(segundos.saturating_add(zona_minutos * 60).saturating_mul(1_000_000_000));
    format!("{:04}-{:02}-{:02} {:02}:{:02}", f.anio, f.mes, f.dia, f.hora, f.minuto)
}

/// La ruta como la ve un programa de esa distribución de Linux: las personas en
/// `/home`, lo de la distribución en `/` y lo demás bajo `/nuvarok`.
pub fn en_linux(distribucion: &str, ruta: &str) -> String {
    let dentro = |prefijo: &str| ruta.strip_prefix(prefijo).filter(|r| r.starts_with('/'));
    if let Some(r) = dentro("/personas") {
        return format!("/home{}", r);
    }
    match dentro(&format!("/linux/{}", distribucion)) {
        Some(r) => String::from(r),
        None => format!("/nuvarok{}", ruta),
    }
}
