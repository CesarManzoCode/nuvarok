//! Los paquetes de información que acompañan a la imagen y al sonido (CTA-861
//! y HDMI). Todos salen con la misma forma: `[0]` tipo, `[1]` versión, `[2]`
//! largo, `[3]` suma de comprobación y desde `[4]` los datos; el resto en cero.
//! Declaración: `docs/declaraciones/video-edid.md`.

pub use crate::edid::eld;

use crate::edid::Edid;
use crate::interfaz::Modo;
use crate::tiempos::{self, Forma};

pub const TIPO_FABRICANTE: u8 = 0x81;
pub const TIPO_AVI: u8 = 0x82;
pub const TIPO_SPD: u8 = 0x83;
pub const TIPO_AUDIO: u8 = 0x84;

/// Arma la cabecera y la suma: todos los bytes usados suman cero.
fn cerrar(tipo: u8, version: u8, datos: &[u8]) -> [u8; 32] {
    let mut c = [0u8; 32];
    let largo = datos.len().min(28);
    c[0] = tipo;
    c[1] = version;
    c[2] = largo as u8;
    c[4..4 + largo].copy_from_slice(&datos[..largo]);
    let suma = c.iter().fold(0u8, |a, &b| a.wrapping_add(b));
    c[3] = suma.wrapping_neg();
    c
}

/// El VIC de los modos 4K que HDMI 1.4 anuncia en su propio paquete, o 0.
pub fn vic_hdmi(modo: &Modo) -> u8 {
    let igual = |vic: u8| tiempos::cea(vic).is_some_and(|m| Modo { vic: 0, preferido: false, ..*modo } == Modo { vic: 0, ..m });
    [(95, 1), (94, 2), (93, 3), (98, 4)].iter().find(|&&(vic, _)| igual(vic)).map_or(0, |&(_, propio)| propio)
}

/// AVI de una imagen RGB sin barras. `edid` dice si se puede pedir el rango
/// completo; sin eso va el de fábrica de cada modo.
pub fn avi(modo: &Modo, edid: Option<&Edid>) -> [u8; 32] {
    // Un modo 4K de HDMI se anuncia solo en el paquete de fabricante.
    let vic = if vic_hdmi(modo) != 0 { 0 } else { modo.vic };
    let forma = match tiempos::forma_cea(vic) {
        Some(Forma::F4x3) => 1,
        Some(Forma::F16x9) => 2,
        Some(_) => 0,
        None if u64::from(modo.ancho) * 3 == u64::from(modo.alto) * 4 => 1,
        None if u64::from(modo.ancho) * 9 == u64::from(modo.alto) * 16 => 2,
        None => 0,
    };
    let completo = edid.is_some_and(Edid::rango_completo_elegible);
    // Los modos de 1440 puntos mandan cada píxel dos veces.
    let repeticion = u8::from(matches!(vic, 6..=9 | 21..=24 | 44 | 45 | 50 | 51 | 54 | 55 | 58 | 59));
    let mut d = [0u8; 13];
    // RGB, con el formato activo presente y pensado para monitor (sin sobrebarrido).
    d[0] = 0x12;
    // La parte activa es la imagen entera.
    d[1] = forma << 4 | 8;
    d[2] = if completo { 2 << 2 } else { 0 };
    d[3] = vic;
    d[4] = repeticion;
    let version = if vic >= 128 { 3 } else { 2 };
    cerrar(TIPO_AVI, version, &d)
}

/// El paquete de fabricante de HDMI (para los modos 4K de HDMI 1.4).
pub fn vendor_hdmi(modo: &Modo) -> [u8; 32] {
    let propio = vic_hdmi(modo);
    // Identificador de HDMI, formato de video y, si es 4K, su código.
    let datos = [0x03, 0x0c, 0x00, if propio != 0 { 1 << 5 } else { 0 }, propio];
    cerrar(TIPO_FABRICANTE, 1, &datos[..if propio != 0 { 5 } else { 4 }])
}

/// Audio: `canales` (2 a 8; 0 = según el flujo) y la asignación de altavoces
/// como código CA de CTA-861 (0 es estéreo). El resto lo dice el propio flujo.
pub fn audio(canales: u8, asignacion: u8) -> [u8; 32] {
    let mut d = [0u8; 10];
    d[0] = if (2..=8).contains(&canales) { canales - 1 } else { 0 };
    d[3] = asignacion;
    cerrar(TIPO_AUDIO, 1, &d)
}

/// Descripción de la fuente: fabricante (hasta 8 letras) y producto (hasta 16).
pub fn spd(fabricante: &str, producto: &str) -> [u8; 32] {
    let mut d = [0u8; 25];
    let copiar = |destino: &mut [u8], texto: &str| {
        for (a, b) in destino.iter_mut().zip(texto.bytes()) {
            *a = if b.is_ascii_graphic() || b == b' ' { b } else { b'?' };
        }
    };
    copiar(&mut d[0..8], fabricante);
    copiar(&mut d[8..24], producto);
    // La fuente es una computadora.
    d[24] = 0x09;
    cerrar(TIPO_SPD, 1, &d)
}
