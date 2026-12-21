//! Nombres y tiempos de NTFS: conversión entre UTF-8 (lo que entrega la
//! interfaz) y UTF-16 (lo que guarda el volumen), comparación de nombres con la
//! tabla `$UpCase` del volumen y tiempos de 100 ns desde 1601.

use alloc::vec::Vec;
use comun::archivos::Tiempo;

/// Largo máximo de un nombre de archivo en unidades UTF-16.
pub const MAX_UNIDADES_NOMBRE: usize = 255;

/// De UTF-8 a UTF-16. Acepta también las unidades sueltas (sustitutos sin
/// pareja) que NTFS permite en un nombre, escritas como secuencias de tres
/// bytes (WTF-8), de modo que todo nombre del volumen se pueda ir y volver.
/// `None` si los bytes no son UTF-8 (ni WTF-8) válido.
pub fn utf8_a_utf16(b: &[u8]) -> Option<Vec<u16>> {
    let mut v = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c < 0x80 {
            v.push(c as u16);
            i += 1;
        } else if c & 0xE0 == 0xC0 {
            let c1 = *b.get(i + 1)?;
            if c1 & 0xC0 != 0x80 {
                return None;
            }
            let cp = (((c & 0x1F) as u32) << 6) | (c1 & 0x3F) as u32;
            if cp < 0x80 {
                return None;
            }
            v.push(cp as u16);
            i += 2;
        } else if c & 0xF0 == 0xE0 {
            let c1 = *b.get(i + 1)?;
            let c2 = *b.get(i + 2)?;
            if c1 & 0xC0 != 0x80 || c2 & 0xC0 != 0x80 {
                return None;
            }
            let cp = (((c & 0x0F) as u32) << 12) | (((c1 & 0x3F) as u32) << 6) | (c2 & 0x3F) as u32;
            if cp < 0x800 {
                return None;
            }
            v.push(cp as u16);
            i += 3;
        } else if c & 0xF8 == 0xF0 {
            let c1 = *b.get(i + 1)?;
            let c2 = *b.get(i + 2)?;
            let c3 = *b.get(i + 3)?;
            if c1 & 0xC0 != 0x80 || c2 & 0xC0 != 0x80 || c3 & 0xC0 != 0x80 {
                return None;
            }
            let cp = (((c & 0x07) as u32) << 18) | (((c1 & 0x3F) as u32) << 12) | (((c2 & 0x3F) as u32) << 6) | (c3 & 0x3F) as u32;
            if !(0x10000..=0x10FFFF).contains(&cp) {
                return None;
            }
            let x = cp - 0x10000;
            v.push(0xD800 | (x >> 10) as u16);
            v.push(0xDC00 | (x & 0x3FF) as u16);
            i += 4;
        } else {
            return None;
        }
    }
    Some(v)
}

/// De UTF-16 a UTF-8, agregando al final de `salida`. Una unidad suelta sale
/// como secuencia de tres bytes (WTF-8) para poder volver a UTF-16 igual.
pub fn utf16_a_utf8(u: &[u16], salida: &mut Vec<u8>) {
    let mut i = 0;
    while i < u.len() {
        let c = u[i] as u32;
        i += 1;
        let cp = if (0xD800..0xDC00).contains(&c) && i < u.len() && (0xDC00..0xE000).contains(&(u[i] as u32)) {
            let bajo = u[i] as u32;
            i += 1;
            0x10000 + ((c - 0xD800) << 10) + (bajo - 0xDC00)
        } else {
            c
        };
        if cp < 0x80 {
            salida.push(cp as u8);
        } else if cp < 0x800 {
            salida.push(0xC0 | (cp >> 6) as u8);
            salida.push(0x80 | (cp & 0x3F) as u8);
        } else if cp < 0x10000 {
            salida.push(0xE0 | (cp >> 12) as u8);
            salida.push(0x80 | ((cp >> 6) & 0x3F) as u8);
            salida.push(0x80 | (cp & 0x3F) as u8);
        } else {
            salida.push(0xF0 | (cp >> 18) as u8);
            salida.push(0x80 | ((cp >> 12) & 0x3F) as u8);
            salida.push(0x80 | ((cp >> 6) & 0x3F) as u8);
            salida.push(0x80 | (cp & 0x3F) as u8);
        }
    }
}

/// La mayúscula de una unidad según la tabla del volumen.
#[inline]
pub fn mayuscula(tabla: &[u16], u: u16) -> u16 {
    tabla.get(u as usize).copied().unwrap_or(u)
}

/// Compara dos nombres sin distinguir mayúsculas (con la tabla `$UpCase`): por
/// el valor numérico de cada unidad en mayúscula y, si una es prefijo de la
/// otra, la más corta primero.
pub fn comparar_sin_mayusculas(tabla: &[u16], a: &[u16], b: &[u16]) -> core::cmp::Ordering {
    let n = a.len().min(b.len());
    for i in 0..n {
        let x = mayuscula(tabla, a[i]);
        let y = mayuscula(tabla, b[i]);
        if x != y {
            return x.cmp(&y);
        }
    }
    a.len().cmp(&b.len())
}

/// El orden de los nombres en un índice `$I30` (`COLLATION_FILE_NAME`): primero
/// sin distinguir mayúsculas y, si empatan, por las unidades tal cual.
pub fn comparar_nombres(tabla: &[u16], a: &[u16], b: &[u16]) -> core::cmp::Ordering {
    match comparar_sin_mayusculas(tabla, a, b) {
        core::cmp::Ordering::Equal => a.cmp(b),
        o => o,
    }
}

/// Si el nombre vale en el espacio de nombres Win32: ningún carácter de
/// control ni `" * / : < > ? \ |`, y sin punto ni espacio al final.
pub fn es_nombre_win32(u: &[u16]) -> bool {
    if u.is_empty() {
        return false;
    }
    for &c in u {
        if c < 0x20 || matches!(c, 0x22 | 0x2A | 0x2F | 0x3A | 0x3C | 0x3E | 0x3F | 0x5C | 0x7C) {
            return false;
        }
    }
    let ultimo = u[u.len() - 1];
    ultimo != b'.' as u16 && ultimo != b' ' as u16
}

/// Si el nombre ya es un nombre corto (8.3) válido tal cual: base de hasta 8 y
/// extensión de hasta 3 caracteres ASCII permitidos, sin minúsculas.
pub fn es_nombre_8_3(u: &[u16]) -> bool {
    if u.is_empty() || u.len() > 12 {
        return false;
    }
    let permitido = |c: u16| -> bool {
        c < 0x80 && {
            let b = c as u8;
            b.is_ascii_uppercase() || b.is_ascii_digit() || b"!#$%&'()-@^_`{}~".contains(&b)
        }
    };
    let punto = u.iter().position(|&c| c == b'.' as u16);
    let (base, ext) = match punto {
        Some(p) => (&u[..p], &u[p + 1..]),
        None => (u, &u[0..0]),
    };
    if base.is_empty() || base.len() > 8 || ext.len() > 3 || (punto.is_some() && ext.is_empty()) {
        return false;
    }
    base.iter().all(|&c| permitido(c)) && ext.iter().all(|&c| permitido(c))
}

/// La tabla `$UpCase` que escribe el formateador: para cada unidad UTF-16, su
/// mayúscula simple si existe y cabe en una sola unidad. Las letras fuera de
/// ASCII no se pasan a ASCII (como ı o ſ), igual que hace Windows.
pub fn tabla_mayusculas() -> Vec<u16> {
    let mut t = Vec::with_capacity(65536);
    for u in 0..65536u32 {
        let mut m = u as u16;
        if let Some(c) = char::from_u32(u) {
            let mut it = c.to_uppercase();
            if let (Some(x), None) = (it.next(), it.next()) {
                let x = x as u32;
                if x < 0x10000 && !(u >= 0x80 && x < 0x80) {
                    m = x as u16;
                }
            }
        }
        t.push(m);
    }
    t
}

const EPOCA_UNIX: i128 = 11_644_473_600;

/// De hora de Nuvarok a tiempo NTFS (100 ns desde 1601-01-01). Antes de 1601
/// da 0 y después de lo que cabe, el máximo.
pub fn a_ntfs(t: Tiempo) -> u64 {
    let v = (t.segundos as i128 + EPOCA_UNIX) * 10_000_000 + (t.nanosegundos / 100) as i128;
    if v < 0 {
        0
    } else if v > u64::MAX as i128 {
        u64::MAX
    } else {
        v as u64
    }
}

/// De tiempo NTFS a hora de Nuvarok.
pub fn de_ntfs(v: u64) -> Tiempo {
    Tiempo { segundos: (v / 10_000_000) as i64 - EPOCA_UNIX as i64, nanosegundos: ((v % 10_000_000) * 100) as u32 }
}
