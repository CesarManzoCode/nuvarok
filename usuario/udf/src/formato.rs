//! Los campos de ECMA-167 y de UDF: etiquetas, textos CS0 y fechas.

use alloc::string::String;
use alloc::vec::Vec;

use comun::archivos::Tiempo;

pub mod id {
    pub const ANCLA: u16 = 2;
    pub const PARTICION: u16 = 5;
    pub const VOLUMEN_LOGICO: u16 = 6;
    pub const FIN: u16 = 8;
    pub const CONJUNTO_ARCHIVOS: u16 = 0x100;
    pub const IDENTIFICADOR: u16 = 0x101;
    pub const MAS_DESCRIPTORES: u16 = 0x102;
    pub const ENTRADA: u16 = 0x105;
    pub const ENTRADA_EXTENDIDA: u16 = 0x10a;
}

pub fn u16_en(b: &[u8], d: usize) -> u16 {
    b.get(d..d + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]))
}

pub fn u32_en(b: &[u8], d: usize) -> u32 {
    b.get(d..d + 4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

pub fn u64_en(b: &[u8], d: usize) -> u64 {
    u64::from(u32_en(b, d)) | u64::from(u32_en(b, d + 4)) << 32
}

/// CRC-16 con el polinomio x^16 + x^12 + x^5 + 1 desde cero.
fn crc(datos: &[u8]) -> u16 {
    datos.iter().fold(0u16, |mut c, b| {
        c ^= u16::from(*b) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 { c << 1 ^ 0x1021 } else { c << 1 };
        }
        c
    })
}

/// El identificador de la etiqueta si su suma y su CRC cuadran.
pub fn etiqueta(b: &[u8]) -> Option<u16> {
    let cabeza = b.get(..16)?;
    let suma = cabeza.iter().enumerate().filter(|(i, _)| *i != 4).fold(0u8, |s, (_, v)| s.wrapping_add(*v));
    if suma != cabeza[4] {
        return None;
    }
    let cubiertos = b.get(16..16 + usize::from(u16_en(b, 10)))?;
    (crc(cubiertos) == u16_en(b, 8)).then(|| u16_en(b, 0))
}

/// Un texto CS0: el primer byte dice si va de a 8 o de a 16 bits.
pub fn cs0(b: &[u8]) -> Vec<u8> {
    let Some((&ancho, resto)) = b.split_first() else { return Vec::new() };
    let texto: String = match ancho {
        8 => resto.iter().map(|c| char::from(*c)).collect(),
        16 => char::decode_utf16(resto.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])))
            .map(|c| c.unwrap_or('\u{fffd}'))
            .collect(),
        _ => String::new(),
    };
    texto.into_bytes()
}

/// Un campo de texto de largo fijo: el último byte dice cuántos valen.
pub fn dstring(b: &[u8]) -> Vec<u8> {
    let Some((&largo, resto)) = b.split_last() else { return Vec::new() };
    cs0(resto.get(..usize::from(largo)).unwrap_or(&[]))
}

fn dias(anio: i64, mes: i64, dia: i64) -> i64 {
    let a = if mes <= 2 { anio - 1 } else { anio };
    let era = a.div_euclid(400);
    let de_era = a - era * 400;
    let del_anio = (153 * ((mes + 9) % 12) + 2) / 5 + dia - 1;
    era * 146_097 + de_era * 365 + de_era / 4 - de_era / 100 + del_anio - 719_468
}

/// La fecha de 12 bytes; el huso es un número de 12 bits con signo, en minutos.
pub fn fecha(b: &[u8]) -> Tiempo {
    let Some(b) = b.get(..12) else { return Tiempo::ORIGEN };
    let (mes, dia) = (i64::from(b[4]), i64::from(b[5]));
    if !(1..=12).contains(&mes) || !(1..=31).contains(&dia) {
        return Tiempo::ORIGEN;
    }
    let anio = i64::from(u16_en(b, 2) as i16);
    let huso = ((u16_en(b, 0) << 4) as i16) >> 4;
    let huso = if huso == -2047 { 0 } else { i64::from(huso) };
    let s = dias(anio, mes, dia) * 86_400 + i64::from(b[6]) * 3600 + i64::from(b[7]) * 60 + i64::from(b[8]) - huso * 60;
    let micros = u32::from(b[9].min(99)) * 10_000 + u32::from(b[10].min(99)) * 100 + u32::from(b[11].min(99));
    Tiempo::nuevo(s, micros * 1000)
}

/// El nombre de una entidad (`EntityID`): 23 bytes tras el de banderas.
pub fn entidad(b: &[u8]) -> &[u8] {
    let n = b.get(1..24).unwrap_or(&[]);
    n.split(|c| *c == 0).next().unwrap_or(&[])
}
