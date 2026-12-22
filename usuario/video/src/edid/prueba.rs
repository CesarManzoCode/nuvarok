//! La prueba de la lectura: el EDID del monitor de la máquina, casos dañados y
//! tiempos calculados con su valor conocido. No toca ningún aparato.

use super::{bloques, eld, Edid, BLOQUE};
use crate::infoframe;
use crate::interfaz::{Falla, Modo, R};
use crate::tiempos;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// El EDID de un Sceptre F27 por HDMI (bloque base y una extensión CTA).
#[rustfmt::skip]
const MONITOR: [u8; 256] = [
    0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x4e, 0x14, 0xd7, 0x0a, 0x01, 0x00, 0x00, 0x00,
    0x11, 0x21, 0x01, 0x03, 0xb4, 0x3c, 0x21, 0x78, 0x28, 0xee, 0x91, 0xa3, 0x54, 0x4c, 0x99, 0x26,
    0x0f, 0x50, 0x54, 0x21, 0x09, 0x00, 0x31, 0x40, 0x45, 0x40, 0x61, 0x40, 0x81, 0xc0, 0x81, 0x80,
    0x95, 0x00, 0xb3, 0x00, 0x45, 0x4f, 0x02, 0x3a, 0x80, 0x18, 0x71, 0x38, 0x2d, 0x40, 0x58, 0x2c,
    0x45, 0x00, 0x58, 0x4a, 0x21, 0x00, 0x00, 0x1e, 0x00, 0x00, 0x00, 0xfd, 0x00, 0x28, 0x4b, 0x1e,
    0x55, 0x14, 0x00, 0x0a, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0xff, 0x00, 0x30,
    0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x31, 0x00, 0x00, 0x00, 0xfc,
    0x00, 0x53, 0x63, 0x65, 0x70, 0x74, 0x72, 0x65, 0x20, 0x46, 0x32, 0x37, 0x0a, 0x20, 0x01, 0x37,
    0x02, 0x03, 0x25, 0xf1, 0x47, 0x90, 0x1f, 0x04, 0x13, 0x03, 0x01, 0x05, 0x23, 0x09, 0x07, 0x07,
    0x83, 0x01, 0x00, 0x00, 0x67, 0x03, 0x0c, 0x00, 0x10, 0x00, 0x18, 0x28, 0x68, 0x1a, 0x00, 0x00,
    0x01, 0x01, 0x28, 0x4b, 0xe6, 0x50, 0x44, 0x80, 0xa0, 0x70, 0x38, 0x29, 0x40, 0x30, 0x20, 0x35,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1e, 0x7f, 0x21, 0x56, 0xaa, 0x51, 0x00, 0x1e, 0x30, 0x46,
    0x8f, 0x33, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1e, 0xd1, 0x26, 0x40, 0xa0, 0x60, 0x84, 0x29,
    0x30, 0x30, 0x20, 0x35, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1e, 0xac, 0x26, 0x80, 0x18, 0x71,
    0x38, 0x2d, 0x40, 0x30, 0x20, 0x35, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1e, 0x78, 0x13, 0x20,
    0x18, 0x31, 0x58, 0x29, 0x20, 0x30, 0x20, 0x35, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1e, 0x8f,
];

fn exigir(bien: bool, que: impl FnOnce() -> String) -> R<()> {
    if bien { Ok(()) } else { Err(Falla::nueva(que())) }
}

fn tiene(modos: &[Modo], ancho: u32, alto: u32, reloj_khz: u32) -> bool {
    modos.iter().any(|m| m.ancho == ancho && m.alto == alto && m.reloj_khz == reloj_khz)
}

fn monitor() -> R<String> {
    let e = Edid::leer(&MONITOR)?;
    exigir(e.problemas().is_empty(), || format!("el EDID bueno da problemas: {:?}", e.problemas()))?;
    exigir(e.nombre() == "Sceptre F27" && e.fabricante == "SPT", || format!("nombre {} de {}", e.nombre(), e.fabricante))?;
    exigir(e.es_hdmi() && e.reloj_tmds_maximo_khz() == 200_000, || format!("HDMI {} a {} kHz", e.es_hdmi(), e.reloj_tmds_maximo_khz()))?;
    let preferido = e.preferido();
    let esperado = Some(Modo { preferido: true, vic: 16, ..tiempos::cea(16).unwrap_or_default() });
    exigir(preferido == esperado, || format!("preferido {:?}", preferido))?;
    let modos = e.modos();
    for (a, h, r) in [(1920, 1080, 174_880), (1920, 1080, 99_000), (1280, 720, 74_250), (1680, 1050, 146_250), (1440, 900, 106_500), (640, 480, 25_175), (720, 480, 27_000)] {
        exigir(tiene(&modos, a, h, r), || format!("falta {}x{} a {} kHz en {:?}", a, h, r, modos))?;
    }
    let audio = e.audio().ok_or_else(|| Falla::nueva("no encontró el audio"))?;
    exigir(audio.descriptores == [[0x09, 0x07, 0x07]] && audio.altavoces == 1, || format!("audio {:02x?}", audio))?;
    let datos = eld(&audio, true);
    exigir(datos.len() % 4 == 0 && usize::from(datos[2]) * 4 + 4 == datos.len() && datos[4] & 31 == 11 && datos[5] >> 4 == 1, || format!("ELD {:02x?}", datos))?;
    let avi = infoframe::avi(&esperado.unwrap_or_default(), Some(&e));
    let suma = avi.iter().fold(0u8, |a, &b| a.wrapping_add(b));
    exigir(suma == 0 && avi[..3] == [infoframe::TIPO_AVI, 2, 13] && avi[5] == 0x28 && avi[7] == 16, || format!("AVI {:02x?}", avi))?;
    Ok(format!("{}: {} modos, ELD de {} bytes", e.nombre(), modos.len(), datos.len()))
}

fn formulas() -> R<()> {
    let casos = [
        (tiempos::cvt(1920, 1080, 60_000, false), 173_000, 2576, 1120),
        (tiempos::cvt(1920, 1080, 60_000, true), 138_500, 2080, 1111),
        (tiempos::gtf(1024, 768, 60_000), 64_109, 1344, 795),
    ];
    for (m, reloj, h, v) in casos {
        exigir((m.reloj_khz, m.h_total, m.v_total) == (reloj, h, v), || format!("fórmula: se esperaba {} kHz {}x{} y dio {:?}", reloj, h, v, m))?;
    }
    for (ancho, alto, mhz) in [(0, 0, 0), (u32::MAX, u32::MAX, u32::MAX), (8, 1, 1_000_000), (32_768, 32_768, 1000)] {
        // Con datos absurdos basta que respondan.
        let _ = (tiempos::cvt(ancho, alto, mhz, false), tiempos::cvt(ancho, alto, mhz, true), tiempos::gtf(ancho, alto, mhz), tiempos::cvt_reducido_2(ancho, alto, mhz));
    }
    Ok(())
}

/// Una extensión DisplayID 2.0 con un tiempo de tipo VII (1920x1080 a 150 MHz, que el bloque base no trae).
fn con_displayid() -> Vec<u8> {
    let mut b = MONITOR[..BLOQUE].to_vec();
    b[126] = 1;
    let mut x = [0u8; BLOQUE];
    x[..5].copy_from_slice(&[0x70, 0x20, 23, 0, 0]);
    x[5..8].copy_from_slice(&[0x22, 0, 20]);
    // Cada valor va menos uno; el bit alto del frente es la polaridad.
    let campos: [u16; 8] = [1919, 279, 87 | 0x8000, 43, 1079, 44, 3 | 0x8000, 4];
    x[8..12].copy_from_slice(&[0xef, 0x49, 0x02, 0x80]);
    for (i, c) in campos.iter().enumerate() {
        x[12 + 2 * i..14 + 2 * i].copy_from_slice(&c.to_le_bytes());
    }
    x[28] = x[1..28].iter().fold(0u8, |a, &b| a.wrapping_add(b)).wrapping_neg();
    x[127] = x[..127].iter().fold(0u8, |a, &b| a.wrapping_add(b)).wrapping_neg();
    b.extend_from_slice(&x);
    b
}

/// Ningún recorte ni byte cambiado puede detener el programa.
fn danados() -> R<String> {
    for largo in 0..MONITOR.len() {
        let r = Edid::leer(&MONITOR[..largo]);
        if largo < BLOQUE {
            exigir(r.is_err(), || format!("aceptó {} bytes", largo))?;
        } else {
            let e = r?;
            exigir(!e.problemas().is_empty() && !e.modos().is_empty(), || format!("recortado a {}: {:?}", largo, e.problemas()))?;
        }
    }
    let mut roto = MONITOR;
    roto[BLOQUE - 1] ^= 0x55;
    let e = Edid::leer(&roto)?;
    exigir(e.problemas().len() == 1 && e.es_hdmi(), || format!("suma dañada: {:?}", e.problemas()))?;
    exigir(Edid::leer(&[0x5a; 256]).is_err(), || String::from("aceptó relleno como EDID"))?;

    // Bytes al azar repetibles, con la cabecera buena y las tres clases de extensión.
    let mut semilla = 0x2463_9a5bu32;
    let mut leidos = 0;
    for vuelta in 0..600u32 {
        let mut b = Vec::from(MONITOR);
        b.extend_from_slice(&MONITOR[BLOQUE..]);
        b[126] = 2;
        for (i, byte) in b.iter_mut().enumerate().skip(8) {
            semilla ^= semilla << 13;
            semilla ^= semilla >> 17;
            semilla ^= semilla << 5;
            // Unas vueltas cambian pocos bytes y otras casi todos.
            if i != 126 && semilla % 100 < 1 + vuelta % 90 {
                *byte = (semilla >> 8) as u8;
            }
        }
        if vuelta % 3 == 0 {
            b[2 * BLOQUE] = 0x70;
            b[2 * BLOQUE + 1] = 0x20;
            b[2 * BLOQUE + 2] = 121;
        }
        let _ = bloques(&b);
        let e = Edid::leer(&b)?;
        if let Some(a) = e.audio() {
            let _ = eld(&a, vuelta % 2 == 0);
        }
        for m in e.modos() {
            let _ = (infoframe::avi(&m, Some(&e)), infoframe::vendor_hdmi(&m), m.milihertz());
        }
        leidos += 1;
    }

    let d = con_displayid();
    let e = Edid::leer(&d)?;
    exigir(e.problemas().is_empty() && tiene(&e.modos(), 1920, 1080, 150_000), || format!("DisplayID: {:?} {:?}", e.problemas(), e.modos()))?;
    Ok(format!("{} EDID alterados leídos", leidos))
}

/// Todo lo que promete la pieza; devuelve el resumen o el primer fallo.
pub fn probar() -> R<String> {
    let monitor = monitor()?;
    formulas()?;
    let danados = danados()?;
    Ok(format!("{}; {} modos DMT; {}", monitor, tiempos::dmt().len(), danados))
}
