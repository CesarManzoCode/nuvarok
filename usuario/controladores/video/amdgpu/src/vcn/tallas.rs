//! Cuánta memoria pide cada norma y cada generación: las referencias internas
//! y el contexto del firmware (las cuentas de `ac_vcn_dec.c`, ver I-124).

use super::generacion::Generacion;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Estandar {
    H264,
    H265,
    Vp9,
    Av1,
}

/// La parte fija de la sesión; detrás va el contexto de la norma.
pub const SESION: u64 = 128 << 10;

/// Múltiplo al que van el paso y el alto de las referencias internas.
pub fn alineacion(generacion: Generacion, norma: Estandar, ancho: u32, diez: bool) -> u32 {
    match (generacion, norma) {
        (Generacion::V1 | Generacion::Uvd7, _) => 32,
        _ if ancho <= 32 => 32,
        (Generacion::V5, _) | (_, Estandar::Vp9 | Estandar::Av1) => 64,
        (_, Estandar::H265) if diez => 64,
        _ => 32,
    }
}

fn arriba(v: u64, a: u64) -> u64 {
    v.next_multiple_of(a.max(1))
}

/// La memoria de las referencias para `huecos` imágenes de hasta `ancho`×`alto`.
pub fn referencias(generacion: Generacion, norma: Estandar, ancho: u32, alto: u32, diez: bool, huecos: u64) -> u64 {
    let a = u64::from(alineacion(generacion, norma, ancho, diez));
    let (ancho, alto) = (arriba(u64::from(ancho), 16), arriba(u64::from(alto), 16));
    let puntos = arriba(ancho, a) * arriba(alto, a);
    let imagen = arriba(puntos + puntos / 2, 1024);
    match norma {
        Estandar::H264 => imagen * huecos,
        Estandar::H265 if diez => arriba(puntos * 9 / 4, 256) * huecos,
        Estandar::H265 => arriba(puntos * 3 / 2, 256) * huecos,
        Estandar::Vp9 if diez => imagen * huecos * 3 / 2,
        Estandar::Vp9 => imagen * huecos,
        // Con sitio para 10 bits, que el flujo puede pedir en cualquier cuadro.
        Estandar::Av1 => imagen * huecos * 3 / 2,
    }
}

/// El contexto que el firmware guarda además de la sesión.
pub fn contexto(generacion: Generacion, norma: Estandar, ancho: u32, alto: u32, diez: bool, huecos: u64) -> u64 {
    let (ancho, alto) = (arriba(u64::from(ancho), 16), arriba(u64::from(alto), 16));
    let hevc8 = || (ancho + 255) / 16 * ((alto + 255) / 16) * 16 * huecos + 52 * 1024;
    match norma {
        Estandar::H264 => huecos * arriba((ancho / 16) * arriba(alto / 16, 2) * 192, 256),
        Estandar::H265 if diez => {
            // Con bloques de 64×64.
            let (en_ancho, en_alto) = (ancho.div_ceil(64), alto.div_ceil(64));
            let por_fila = arriba(en_ancho * 16 * 16, 256);
            let izquierda = 4096 / 16 * (32 + 16 * 4);
            let filtro = 2 * ((alto * 8).div_ceil(2048) * 2 * 2048 + 1024);
            huecos * por_fila * en_alto + izquierda + filtro
        }
        Estandar::H265 => hevc8(),
        Estandar::Vp9 => {
            let mut total = 2304 * 5;
            total += if generacion == Generacion::V1 {
                32 * 2 * 64 * 64 + 9 * 64 * 2 * 64 * 64 + 8 * 2 * 4096
            } else {
                32 * 2 * 128 * 68 + 9 * 64 * 2 * 128 * 68 + 8 * 2 * 2 * 8192
            };
            if diez {
                total += 8 * 2 * 4096;
            }
            total
        }
        // El de AV1 no depende de las medidas: ver `contexto_av1`.
        Estandar::Av1 => contexto_av1(generacion),
    }
}

/// El contexto de AV1 es del tamaño del mayor cuadro que admite el motor.
fn contexto_av1(generacion: Generacion) -> u64 {
    let cuadro = probabilidades_av1(generacion).len() as u64 / 4;
    // Filas de bloques de hasta 8K: los filtros guardan sus bordes.
    let bordes = if generacion == Generacion::V5 {
        124_416 + 522_240
    } else {
        124_416 + 248_320 + 96_768 + 27_648
    };
    (9 + 4) * cuadro + 9 * 64 * 34 * 512 + 9 * 64 * 34 * 256 * 5 + bordes * 2 + 68 * 512
}

/// Los cuatro contextos de partida de AV1 (uno por tramo de cuantización), en
/// el formato de cada generación.
pub fn probabilidades_av1(generacion: Generacion) -> &'static [u8] {
    match generacion {
        Generacion::Uvd7 | Generacion::V1 | Generacion::V2 | Generacion::V3 => include_bytes!("../../tablas/av1_v3.bin"),
        _ => include_bytes!("../../tablas/av1_v4.bin"),
    }
}
