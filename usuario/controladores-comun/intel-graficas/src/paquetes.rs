//! Los paquetes que acompañan a la imagen: los infoframes de HDMI (AVI, el del
//! fabricante, el de HDR y el de color profundo) y los paquetes secundarios de
//! DisplayPort (colorimetría y HDR).

use controlador::familias::video::{Codificacion, Colorimetria, TipoSenal};
use pantalla::infoframe;

use crate::chip::Chip;
use crate::estado::Pantalla;
use crate::mmio::Mmio;

// Respecto de la base del transcodificador.
const CONTROL: u32 = 0x200;
const GCP: u32 = 0x210;
const AVI: u32 = 0x220;
const FABRICANTE: u32 = 0x260;
const GMP: u32 = 0x2e0;
const VSC: u32 = 0x320;
const PPS: u32 = 0x350;
const DRM: u32 = 0x440;

const HAY_DRM: u32 = 1 << 28;
const HAY_PPS: u32 = 1 << 24;
const HAY_VSC: u32 = 1 << 20;
const HAY_GCP: u32 = 1 << 16;
const HAY_AVI: u32 = 1 << 12;
const HAY_FABRICANTE: u32 = 1 << 8;
const HAY_GMP: u32 = 1 << 4;
const VSC_QUIEN: u32 = 3 << 25;
const VSC_CABECERA_PROPIA: u32 = 2 << 25;
const GCP_PROFUNDO: u32 = 1 << 2;

/// Escribe `datos` en el búfer de un paquete de `tam` bytes; la cabecera va al
/// final, que es cuando el paquete entra.
fn escribir(m: &Mmio, registro: u32, datos: &[u8], tam: usize) {
    let palabra = |i: usize| {
        let mut p = [0u8; 4];
        for (j, o) in p.iter_mut().enumerate() {
            *o = datos.get(i * 4 + j).copied().unwrap_or(0);
        }
        u32::from_le_bytes(p)
    };
    for i in 1..tam / 4 {
        m.escribir(registro + i as u32 * 4, palabra(i));
    }
    m.escribir(registro, palabra(0));
}

/// Un infoframe de HDMI: tras la cabecera el registro deja un hueco (el ECC).
fn infoframe_hdmi(m: &Mmio, registro: u32, paquete: &[u8; 32]) {
    let mut datos = [0u8; 32];
    datos[..3].copy_from_slice(&paquete[..3]);
    datos[4..].copy_from_slice(&paquete[3..31]);
    escribir(m, registro, &datos, 32);
}

/// Un paquete secundario de DisplayPort: cabecera de 4 bytes y datos.
fn secundario(m: &Mmio, registro: u32, cabecera: [u8; 4], datos: &[u8], tam: usize) {
    let mut todo = [0u8; 132];
    todo[..4].copy_from_slice(&cabecera);
    let n = datos.len().min(128);
    todo[4..4 + n].copy_from_slice(&datos[..n]);
    escribir(m, registro, &todo[..tam], tam);
}

/// Si la colorimetría no se puede decir con los campos de siempre.
pub fn gama_amplia(c: Colorimetria) -> bool {
    matches!(c, Colorimetria::Bt2020 | Colorimetria::DciP3)
}

/// El paquete VSC con la colorimetría y la profundidad (DP 1.4a, revisión 5).
fn vsc(p: &Pantalla) -> [u8; 32] {
    let mut d = [0u8; 32];
    d[16] = match p.colorimetria {
        Colorimetria::Bt2020 => 6,
        Colorimetria::DciP3 => 4,
        _ => 0,
    };
    d[17] = if p.bits == 10 { 2 } else { 1 };
    d
}

/// Pone los paquetes que pide `p` y quita los demás. Devuelve sin hacer nada
/// con señales que no los llevan.
pub fn poner(m: &Mmio, chip: &Chip, p: &Pantalla) {
    let t = p.trans;
    let mut hay = 0u32;
    match p.senal {
        TipoSenal::Hdmi => {
            infoframe_hdmi(m, t + AVI, &infoframe::avi_con(&p.modo, None, Codificacion::Rgb, p.colorimetria));
            hay |= HAY_AVI;
            if infoframe::vic_hdmi(&p.modo) != 0 {
                infoframe_hdmi(m, t + FABRICANTE, &infoframe::vendor_hdmi(&p.modo));
                hay |= HAY_FABRICANTE;
            }
            if p.hdr.is_some() && chip.pantalla >= 10 {
                infoframe_hdmi(m, t + DRM, &infoframe::hdr(p.hdr.as_ref()));
                hay |= HAY_DRM;
            }
            m.escribir(t + GCP, if p.bits > 8 { GCP_PROFUNDO } else { 0 });
            hay |= HAY_GCP;
        }
        TipoSenal::DisplayPort | TipoSenal::Panel => {
            if gama_amplia(p.colorimetria) {
                secundario(m, t + VSC, [0, 7, 5, 0x13], &vsc(p), 36);
                hay |= HAY_VSC;
            }
            if p.hdr.is_some() {
                let (cabecera, datos) = infoframe::hdr_dp(p.hdr.as_ref());
                secundario(m, t + GMP, cabecera, &datos, 36);
                hay |= HAY_GMP;
            }
        }
        _ => {}
    }
    let todos = HAY_DRM | HAY_VSC | HAY_GCP | HAY_AVI | HAY_FABRICANTE | HAY_GMP | if hay & HAY_VSC != 0 { VSC_QUIEN } else { 0 };
    let hay = hay | if hay & HAY_VSC != 0 { VSC_CABECERA_PROPIA } else { 0 };
    m.cambiar(t + CONTROL, todos, hay);
}

/// Los parámetros de DSC que el monitor necesita antes de la imagen comprimida.
pub fn pps(m: &Mmio, trans: u32, cabecera: [u8; 4], datos: &[u8; 128]) {
    secundario(m, trans + PPS, cabecera, datos, 132);
    m.cambiar(trans + CONTROL, 0, HAY_PPS);
}

/// Al apagar la salida no queda ningún paquete puesto.
pub fn quitar(m: &Mmio, trans: u32) {
    m.cambiar(trans + CONTROL, HAY_DRM | HAY_PPS | HAY_VSC | HAY_GCP | HAY_AVI | HAY_FABRICANTE | HAY_GMP, 0);
}
