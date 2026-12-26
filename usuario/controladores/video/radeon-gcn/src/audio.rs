//! HDMI: los paquetes de información de la imagen y el sonido. El bloque AFMT
//! de cada codificador digital arma los paquetes; el sonido sale de una de las
//! patas del códec Azalia de la gráfica, que ve la placa de sonido HDA propia
//! de la gráfica. Por DisplayPort no se manda sonido.

use alloc::format;

use controlador::familias::video::AudioMonitor;
use controlador::{Causa, Fallo};

use crate::chip::{Chip, Dce};
use crate::mmio::Mmio;
use crate::modo::base_dig;

/// Un registro del codificador digital: en DCE 6 y 8, y en DCE 10 y 11.
#[derive(Clone, Copy)]
struct R(u32, u32);

const HDMI_CONTROL: R = R(0x1c0c, 0x4a09);
const HDMI_AUDIO_PACKET_CONTROL: R = R(0x1c0e, 0x4a0b);
const HDMI_ACR_PACKET_CONTROL: R = R(0x1c0f, 0x4a0c);
const HDMI_VBI_PACKET_CONTROL: R = R(0x1c10, 0x4a0d);
const HDMI_INFOFRAME_CONTROL0: R = R(0x1c11, 0x4a0e);
const HDMI_INFOFRAME_CONTROL1: R = R(0x1c12, 0x4a0f);
const HDMI_GC: R = R(0x1c16, 0x4a13);
const AFMT_AUDIO_PACKET_CONTROL2: R = R(0x1c17, 0x4a14);
const AFMT_AVI_INFO0: R = R(0x1c21, 0x4a1e);
/// Tres pares CTS y N, para 32, 44,1 y 48 kHz.
const HDMI_ACR_32_0: R = R(0x1c37, 0x4a2e);
const AFMT_60958_0: R = R(0x1c41, 0x4a38);
const AFMT_60958_1: R = R(0x1c42, 0x4a39);
const AFMT_AUDIO_CRC_CONTROL: R = R(0x1c43, 0x4a3a);
const AFMT_RAMP_CONTROL0: R = R(0x1c44, 0x4a3b);
const AFMT_60958_2: R = R(0x1c48, 0x4a3f);
const AFMT_AUDIO_PACKET_CONTROL: R = R(0x1c4b, 0x4a42);
const AFMT_INFOFRAME_CONTROL0: R = R(0x1c4d, 0x4a44);
const AFMT_AUDIO_SRC_CONTROL: R = R(0x1c4f, 0x4a45);

const DCCG_AUDIO_DTO_SOURCE: u32 = 0x016b;
const DCCG_AUDIO_DTO0_PHASE: u32 = 0x016c;
const DCCG_AUDIO_DTO0_MODULE: u32 = 0x016d;

/// Registros de una pata del códec, por índice y dato.
const PIN_HABLANTES: u32 = 0x25;
/// El primero de los descriptores cortos; el del formato `n` es este más `n - 1`.
const PIN_DESCRIPTOR: u32 = 0x28;
const PIN_ENCHUFE: u32 = 0x54;
const PIN_CONFIGURACION: u32 = 0x56;
const PIN_SONIDO: u32 = 1 << 31;

fn en(dce: Dce, dig: u8, r: R) -> u32 {
    (if dce < Dce::V10 { r.0 } else { r.1 }) + base_dig(dce, dig)
}

fn patas(chip: Chip) -> u8 {
    match chip {
        Chip::Tahiti | Chip::Pitcairn | Chip::Verde => 6,
        Chip::Oland => 2,
        Chip::Hainan | Chip::Topaz => 0,
        Chip::Kabini | Chip::Mullins => 3,
        Chip::Polaris10 | Chip::VegaM => 8,
        Chip::Polaris11 | Chip::Polaris12 => 6,
        _ => 7,
    }
}

/// El índice de una pata; el dato es el registro siguiente.
fn indice_de_pata(dce: Dce, n: u8) -> u32 {
    if dce < Dce::V10 {
        [0x1780, 0x1786, 0x178c, 0x1792, 0x1798, 0x179d, 0x17a4].get(usize::from(n)).copied().unwrap_or(0x1780)
    } else {
        0x17a8 + 4 * u32::from(n)
    }
}

fn leer_pata(mmio: &Mmio, dce: Dce, n: u8, r: u32) -> u32 {
    let i = indice_de_pata(dce, n);
    mmio.escribir(i, r);
    mmio.leer(i + 1)
}

fn escribir_pata(mmio: &Mmio, dce: Dce, n: u8, r: u32, v: u32) {
    let i = indice_de_pata(dce, n);
    mmio.escribir(i, r);
    mmio.escribir(i + 1, v);
}

/// Una pata libre de las que la placa cablea.
pub fn elegir_pata(mmio: &Mmio, chip: Chip, dce: Dce, ocupadas: &[u8]) -> Option<u8> {
    (0..patas(chip)).find(|&n| {
        // Los dos bits altos: cómo está cableada; 1 es «a ninguna parte».
        !ocupadas.contains(&n) && leer_pata(mmio, dce, n, PIN_CONFIGURACION) >> 30 != 1
    })
}

fn paquete(mmio: &Mmio, registro: u32, c: &[u8]) {
    let palabra = |d: usize| u32::from_le_bytes([c[d], c[d + 1], c[d + 2], c[d + 3]]);
    mmio.escribir(registro, palabra(3));
    mmio.escribir(registro + 1, palabra(7));
    mmio.escribir(registro + 2, palabra(11));
    // Los dos últimos bytes y la versión del paquete.
    mmio.escribir(registro + 3, u32::from(c[15]) | u32::from(c[16]) << 8 | u32::from(c[1]) << 24);
}

/// Prepara el codificador de una salida HDMI y manda su paquete AVI.
pub fn paquetes_hdmi(mmio: &Mmio, dce: Dce, dig: u8, avi: &[u8; 32]) {
    let r = |x: R| en(dce, dig, x);
    // Ocho bits por color: sin color profundo.
    mmio.cambiar(r(HDMI_CONTROL), 1 << 24 | 3 << 28, 0);
    // Paquetes nulos y de control general en cada imagen.
    mmio.escribir(r(HDMI_VBI_PACKET_CONTROL), 1 | 1 << 4 | 1 << 5);
    mmio.escribir(r(HDMI_GC), 0);
    paquete(mmio, r(AFMT_AVI_INFO0), avi);
    mmio.cambiar(r(HDMI_INFOFRAME_CONTROL0), 0, 1 | 1 << 1);
    mmio.cambiar(r(HDMI_INFOFRAME_CONTROL1), 0x3f, 2);
}

/// Los valores de regeneración del reloj de sonido para un reloj TMDS.
fn acr(reloj_khz: u32, muestreo: u64, n: u64) -> (u32, u32) {
    let cts = (u64::from(reloj_khz) * 1000 * n + 64 * muestreo) / (128 * muestreo);
    (cts as u32, n as u32)
}

/// El sonido de una salida HDMI que ya tiene imagen.
pub fn encender(
    mmio: &Mmio,
    dce: Dce,
    dig: u8,
    crtc: u8,
    pata: u8,
    reloj_khz: u32,
    monitor: &AudioMonitor,
) -> Result<(), Fallo> {
    if reloj_khz == 0 {
        return Err(Fallo::nuevo(Causa::Argumento, format!("sonido sin reloj de píxel en el codificador {dig}")));
    }
    let r = |x: R| en(dce, dig, x);
    escribir_pata(mmio, dce, pata, PIN_ENCHUFE, 0);
    // El reloj del códec: 24 MHz como fracción del reloj de píxel.
    mmio.cambiar(DCCG_AUDIO_DTO_SOURCE, 0x37, u32::from(crtc) & 7);
    mmio.escribir(DCCG_AUDIO_DTO0_PHASE, 24_000);
    mmio.escribir(DCCG_AUDIO_DTO0_MODULE, reloj_khz);

    mmio.escribir(r(AFMT_AUDIO_CRC_CONTROL), 0x1000);
    mmio.escribir(r(HDMI_AUDIO_PACKET_CONTROL), 1 << 4 | 3 << 16);
    mmio.cambiar(r(AFMT_AUDIO_PACKET_CONTROL), 0, 1 << 26);
    // El período de repetición lo pone este programa (CTS por software).
    mmio.escribir(r(HDMI_ACR_PACKET_CONTROL), 1 << 8 | 1 << 12);
    for (n, (muestreo, factor)) in [(32_000, 4096), (44_100, 6272), (48_000, 6144)].into_iter().enumerate() {
        let (cts, factor) = acr(reloj_khz, muestreo, factor);
        let base = r(HDMI_ACR_32_0) + 2 * n as u32;
        mmio.escribir(base, cts << 12);
        mmio.escribir(base + 1, factor);
    }
    // Estado de canal IEC 60958: el número de canal de cada muestra.
    mmio.escribir(r(AFMT_60958_0), 1 << 20);
    mmio.escribir(r(AFMT_60958_1), 2 << 20);
    mmio.escribir(r(AFMT_60958_2), 3 | 4 << 4 | 5 << 8 | 6 << 12 | 7 << 16 | 8 << 20);
    mmio.escribir(r(AFMT_AUDIO_PACKET_CONTROL2), 0xff << 8);
    mmio.escribir(r(AFMT_AUDIO_SRC_CONTROL), u32::from(pata));

    // Altavoces y formatos que acepta el monitor, para quien lee el códec.
    let altavoces = u32::from(if monitor.altavoces == 0 { 1 } else { monitor.altavoces });
    let anterior = leer_pata(mmio, dce, pata, PIN_HABLANTES);
    escribir_pata(mmio, dce, pata, PIN_HABLANTES, anterior & !(1 << 17 | 0x7f) | 1 << 16 | altavoces);
    for formato in 1u8..=14 {
        let mut valor = 0u32;
        let mut mayor = None;
        for d in monitor.descriptores.iter().filter(|d| d[0] >> 3 & 0xf == formato) {
            let canales = d[0] & 7;
            if mayor.is_none_or(|m| canales > m) {
                mayor = Some(canales);
                valor = valor & 0xff00_0000 | u32::from(canales) | u32::from(d[1] & 0x7f) << 8 | u32::from(d[2]) << 16;
            }
            // En PCM, además, todas las frecuencias que da en estéreo.
            if formato == 1 {
                valor |= u32::from(d[1] & 0x7f) << 24;
            }
        }
        escribir_pata(mmio, dce, pata, PIN_DESCRIPTOR + u32::from(formato) - 1, valor);
    }

    mmio.cambiar(r(HDMI_INFOFRAME_CONTROL0), 0, 1 << 4 | 1 << 5);
    mmio.cambiar(r(AFMT_INFOFRAME_CONTROL0), 0, 1 << 7);
    mmio.cambiar(r(HDMI_INFOFRAME_CONTROL1), 0x3f << 8, 2 << 8);
    mmio.cambiar(r(AFMT_AUDIO_PACKET_CONTROL), 0, 1);
    for (n, valor) in [0x00ff_ffff, 0x007f_ffff, 1, 1].into_iter().enumerate() {
        mmio.escribir(r(AFMT_RAMP_CONTROL0) + n as u32, valor);
    }
    escribir_pata(mmio, dce, pata, PIN_ENCHUFE, PIN_SONIDO);
    Ok(())
}

pub fn apagar(mmio: &Mmio, dce: Dce, dig: u8, pata: u8) {
    escribir_pata(mmio, dce, pata, PIN_ENCHUFE, 0);
    let r = |x: R| en(dce, dig, x);
    mmio.cambiar(r(AFMT_AUDIO_PACKET_CONTROL), 1, 0);
    mmio.cambiar(r(HDMI_INFOFRAME_CONTROL0), 1 << 4 | 1 << 5, 0);
}
