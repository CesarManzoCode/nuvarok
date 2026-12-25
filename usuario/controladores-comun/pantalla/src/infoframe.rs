//! Los paquetes de información que acompañan a la imagen y al sonido (CTA-861
//! y HDMI). Todos salen con la misma forma: `[0]` tipo, `[1]` versión, `[2]`
//! largo, `[3]` suma de comprobación y desde `[4]` los datos; el resto en cero.
//! Declaración: `docs/declaraciones/video-edid.md`.

pub use crate::edid::eld;

use crate::edid::Edid;
use crate::interfaz::Modo;
use crate::tiempos::{self, Forma};
use controlador::familias::video::{Codificacion, Colorimetria, MetadatosHdr, Transferencia};

pub const TIPO_FABRICANTE: u8 = 0x81;
pub const TIPO_AVI: u8 = 0x82;
pub const TIPO_SPD: u8 = 0x83;
pub const TIPO_AUDIO: u8 = 0x84;
pub const TIPO_HDR: u8 = 0x87;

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

/// AVI con la codificación y la colorimetría que se eligieron; lo demás, como
/// `avi`. En `Automatica` y `Rgb` los valores van en RGB.
pub fn avi_con(modo: &Modo, edid: Option<&Edid>, codificacion: Codificacion, colorimetria: Colorimetria) -> [u8; 32] {
    let base = avi(modo, edid);
    let mut d = [0u8; 14];
    d[..13].copy_from_slice(&base[4..17]);
    let ycc = match codificacion {
        Codificacion::Automatica | Codificacion::Rgb => 0,
        Codificacion::Ycc422 => 1,
        Codificacion::Ycc444 => 2,
        Codificacion::Ycc420 => 3,
    };
    d[0] |= ycc << 5;
    if ycc != 0 {
        // El rango de RGB no se aplica; el de YCbCr limitado es 0.
        d[2] &= !(3 << 2);
    }
    let mut largo = 13;
    let mut version = base[1];
    let (norma, extendida) = match colorimetria {
        Colorimetria::Normal => (0, 0),
        Colorimetria::Bt601 => (1, 0),
        Colorimetria::Bt709 => (2, 0),
        Colorimetria::Bt2020 => (3, 6),
        // La extendida 7 manda a la adicional, que es el byte 14 de la versión 4:
        // P3 con blanco D65.
        Colorimetria::DciP3 => {
            d[13] = 0;
            largo = 14;
            version = 4;
            (3, 7)
        }
    };
    d[1] |= norma << 6;
    d[2] |= extendida << 4;
    cerrar(TIPO_AVI, version, &d[..largo])
}

/// Los metadatos estáticos de HDR (CTA-861.3); `None` dice que se volvió a SDR.
pub fn hdr(m: Option<&MetadatosHdr>) -> [u8; 32] {
    let mut d = [0u8; 26];
    if let Some(m) = m {
        d[0] = match m.transferencia {
            Transferencia::Pq => 2,
            Transferencia::Hlg => 3,
        };
        let puntos = m.primarios.iter().chain([&m.blanco]).flat_map(|&(x, y)| [x, y]);
        let resto = [m.luminancia_maxima, m.luminancia_minima, m.maximo_contenido, m.maximo_promedio];
        for (lugar, v) in d[2..].chunks_exact_mut(2).zip(puntos.chain(resto)) {
            lugar.copy_from_slice(&v.to_le_bytes());
        }
    }
    cerrar(TIPO_HDR, 1, &d)
}

/// Los mismos metadatos como paquete secundario de DisplayPort.
pub fn hdr_dp(m: Option<&MetadatosHdr>) -> ([u8; 4], [u8; 32]) {
    let p = hdr(m);
    let mut datos = [0u8; 32];
    // La versión, el largo y los datos, sin la suma.
    datos[0] = p[1];
    datos[1] = p[2];
    datos[2..28].copy_from_slice(&p[4..30]);
    ([0, TIPO_HDR, 0x1d, 0x13 << 2], datos)
}

/// Un paquete de audio como paquete secundario de DisplayPort: su cabecera y
/// sus datos, que son los mismos sin la suma. `revision` es la del monitor (0x12).
pub fn audio_dp(canales: u8, asignacion: u8, revision: u8) -> ([u8; 4], [u8; 28]) {
    let p = audio(canales, asignacion);
    let mut datos = [0u8; 28];
    datos.copy_from_slice(&p[4..]);
    ([0, TIPO_AUDIO, 0x1b, (revision & 0x3f) << 2], datos)
}
