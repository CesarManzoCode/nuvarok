//! Nombres de FAT: el nombre corto 8.3 de cada entrada, el nombre largo
//! (VFAT, en UTF-16 repartido en entradas de 13 unidades) y cómo se pasa de
//! uno a otro.

use alloc::string::String;
use alloc::vec::Vec;

/// Unidades UTF-16 que caben en una entrada de nombre largo.
pub const UNIDADES_POR_ENTRADA: usize = 13;
/// Largo máximo de un nombre largo, en unidades UTF-16.
pub const LARGO_MAXIMO: usize = 255;

/// Bandera del byte reservado de la entrada corta: la base va en minúsculas.
pub const NT_BASE_MINUSCULA: u8 = 0x08;
/// Bandera del byte reservado de la entrada corta: la extensión va en minúsculas.
pub const NT_EXT_MINUSCULA: u8 = 0x10;

/// Segunda mitad de la página de códigos 437, que es la de los nombres cortos
/// si nadie dice otra cosa.
const CP437_ALTO: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', //
    'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', //
    'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', //
    '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', //
    '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', //
    '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀', //
    'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', //
    '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

/// Caracteres que ningún nombre de FAT admite (además de los de control).
const PROHIBIDOS_LARGO: &[char] = &['"', '*', '/', ':', '<', '>', '?', '\\', '|'];
/// Caracteres de más que un nombre corto no admite.
const PROHIBIDOS_CORTO: &[u8] = b"+,;=[] .";

/// Suma de comprobación del nombre corto que llevan sus entradas largas.
pub fn suma(corto: &[u8; 11]) -> u8 {
    let mut s: u8 = 0;
    for &b in corto {
        s = (s >> 1 | (s & 1) << 7).wrapping_add(b);
    }
    s
}

/// El nombre corto tal como se muestra: base y extensión sin relleno, con
/// las banderas de minúsculas aplicadas y los bytes altos por la página 437.
pub fn corto_a_texto(corto: &[u8; 11], nt: u8) -> String {
    let mut s = String::new();
    fn poner(s: &mut String, b: u8, minuscula: bool) {
        let c = if b < 0x80 {
            let c = b as char;
            if minuscula { c.to_ascii_lowercase() } else { c }
        } else {
            CP437_ALTO[(b - 0x80) as usize]
        };
        s.push(c);
    }
    let base_fin = corto[..8].iter().rposition(|&b| b != b' ').map_or(0, |p| p + 1);
    for (i, &b) in corto[..base_fin].iter().enumerate() {
        // 0x05 en el primer byte guarda un 0xE5 real (0xE5 marca borrado).
        let b = if i == 0 && b == 0x05 { 0xE5 } else { b };
        poner(&mut s, b, nt & NT_BASE_MINUSCULA != 0);
    }
    let ext_fin = corto[8..].iter().rposition(|&b| b != b' ').map_or(0, |p| p + 1);
    if ext_fin > 0 {
        s.push('.');
        for &b in &corto[8..8 + ext_fin] {
            poner(&mut s, b, nt & NT_EXT_MINUSCULA != 0);
        }
    }
    s
}

/// Compara dos nombres sin distinguir mayúsculas (como FAT).
pub fn iguales(a: &str, b: &str) -> bool {
    let mut x = a.chars().flat_map(char::to_lowercase);
    let mut y = b.chars().flat_map(char::to_lowercase);
    loop {
        match (x.next(), y.next()) {
            (None, None) => return true,
            (Some(p), Some(q)) if p == q => {}
            _ => return false,
        }
    }
}

/// Comprueba que `nombre` pueda ser el nombre de una entrada y lo devuelve en
/// UTF-16. Rechaza el vacío, `.`, `..`, los caracteres de control y los
/// prohibidos, los nombres que terminan en punto o espacio y los de más de
/// 255 unidades UTF-16.
pub fn validar(nombre: &str) -> Option<Vec<u16>> {
    if nombre.is_empty() || nombre == "." || nombre == ".." {
        return None;
    }
    if nombre.ends_with('.') || nombre.ends_with(' ') {
        return None;
    }
    if nombre.chars().any(|c| (c as u32) < 0x20 || c == '\u{7f}' || PROHIBIDOS_LARGO.contains(&c)) {
        return None;
    }
    let utf16: Vec<u16> = nombre.encode_utf16().collect();
    if utf16.len() > LARGO_MAXIMO {
        return None;
    }
    Some(utf16)
}

/// Si el nombre ya es un nombre corto válido, su forma de 11 bytes y las
/// banderas de minúsculas. Solo si base y extensión están cada una toda en
/// mayúsculas o toda en minúsculas (lo mixto necesita nombre largo).
pub fn como_corto(nombre: &str) -> Option<([u8; 11], u8)> {
    if !nombre.is_ascii() || nombre.starts_with('.') {
        return None;
    }
    let (base, ext) = match nombre.rfind('.') {
        Some(p) => (&nombre[..p], &nombre[p + 1..]),
        None => (nombre, ""),
    };
    if base.is_empty() || base.len() > 8 || ext.len() > 3 {
        return None;
    }
    let valido = |s: &str| s.bytes().all(|b| b > 0x20 && !PROHIBIDOS_CORTO.contains(&b) && !b"\"*/:<>?\\|".contains(&b));
    if !valido(base) || !valido(ext) {
        return None;
    }
    let caso = |s: &str| -> Option<bool> {
        let mayus = s.bytes().any(|b| b.is_ascii_uppercase());
        let minus = s.bytes().any(|b| b.is_ascii_lowercase());
        match (mayus, minus) {
            (true, true) => None,
            (_, m) => Some(m),
        }
    };
    let base_minus = caso(base)?;
    let ext_minus = caso(ext)?;
    let mut corto = [b' '; 11];
    for (i, b) in base.bytes().enumerate() {
        corto[i] = b.to_ascii_uppercase();
    }
    for (i, b) in ext.bytes().enumerate() {
        corto[8 + i] = b.to_ascii_uppercase();
    }
    if corto[0] == 0xE5 {
        corto[0] = 0x05;
    }
    let mut nt = 0;
    if base_minus {
        nt |= NT_BASE_MINUSCULA;
    }
    if ext_minus {
        nt |= NT_EXT_MINUSCULA;
    }
    Some((corto, nt))
}

/// La base y la extensión con que se forman los nombres cortos de un nombre
/// largo: en mayúsculas, sin espacios ni puntos de más, con `_` en lugar de
/// lo que un nombre corto no admite. Base de hasta 8 bytes y extensión de
/// hasta 3, la extensión sacada de lo que sigue al último punto.
pub fn base_corta(nombre: &str) -> ([u8; 8], usize, [u8; 3], usize) {
    let sin_iniciales = nombre.trim_start_matches(['.', ' ']);
    let (base, ext) = match sin_iniciales.rfind('.') {
        Some(p) => (&sin_iniciales[..p], &sin_iniciales[p + 1..]),
        None => (sin_iniciales, ""),
    };
    let convertir = |c: char| -> Option<u8> {
        if c == ' ' || c == '.' {
            None
        } else if c.is_ascii() && !PROHIBIDOS_CORTO.contains(&(c as u8)) {
            Some((c as u8).to_ascii_uppercase())
        } else {
            Some(b'_')
        }
    };
    let mut b = [b' '; 8];
    let mut nb = 0;
    for c in base.chars().filter_map(convertir) {
        if nb == 8 {
            break;
        }
        b[nb] = c;
        nb += 1;
    }
    if nb == 0 {
        b[0] = b'_';
        nb = 1;
    }
    let mut e = [b' '; 3];
    let mut ne = 0;
    for c in ext.chars().filter_map(convertir) {
        if ne == 3 {
            break;
        }
        e[ne] = c;
        ne += 1;
    }
    (b, nb, e, ne)
}

/// Nombre corto con cola numérica `~n`: la base se recorta para que quepa.
pub fn con_cola(base: &[u8; 8], largo_base: usize, ext: &[u8; 3], n: u32) -> [u8; 11] {
    let mut cola = [0u8; 8];
    let mut digitos = 0;
    let mut v = n;
    loop {
        cola[digitos] = b'0' + (v % 10) as u8;
        digitos += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let largo_cola = digitos + 1;
    let base_queda = largo_base.min(8 - largo_cola);
    let mut corto = [b' '; 11];
    corto[..base_queda].copy_from_slice(&base[..base_queda]);
    corto[base_queda] = b'~';
    for i in 0..digitos {
        corto[base_queda + 1 + i] = cola[digitos - 1 - i];
    }
    corto[8..].copy_from_slice(ext);
    if corto[0] == 0xE5 {
        corto[0] = 0x05;
    }
    corto
}

/// Cuántas entradas largas necesita un nombre de `unidades` UTF-16.
pub fn entradas_largas(unidades: usize) -> usize {
    unidades.div_ceil(UNIDADES_POR_ENTRADA)
}

/// Las entradas largas de un nombre, en el orden en que van en el directorio
/// (la última parte primero, marcada con 0x40).
pub fn armar_largas(utf16: &[u16], suma: u8) -> Vec<[u8; 32]> {
    let n = entradas_largas(utf16.len());
    let mut salida = Vec::with_capacity(n);
    for orden in (1..=n).rev() {
        let mut e = [0u8; 32];
        e[0] = orden as u8 | if orden == n { 0x40 } else { 0 };
        e[11] = 0x0F;
        e[12] = 0;
        e[13] = suma;
        let inicio = (orden - 1) * UNIDADES_POR_ENTRADA;
        for j in 0..UNIDADES_POR_ENTRADA {
            let i = inicio + j;
            // Después del nombre va un 0 y el resto se rellena con 0xFFFF.
            let u: u16 = if i < utf16.len() {
                utf16[i]
            } else if i == utf16.len() {
                0
            } else {
                0xFFFF
            };
            let pos = POSICIONES_LARGAS[j];
            e[pos..pos + 2].copy_from_slice(&u.to_le_bytes());
        }
        salida.push(e);
    }
    salida
}

/// Dónde va cada una de las 13 unidades dentro de una entrada larga.
pub const POSICIONES_LARGAS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

/// Las 13 unidades de una entrada larga.
pub fn unidades_de(e: &[u8; 32]) -> [u16; 13] {
    let mut u = [0u16; 13];
    for (j, &pos) in POSICIONES_LARGAS.iter().enumerate() {
        u[j] = u16::from_le_bytes([e[pos], e[pos + 1]]);
    }
    u
}
