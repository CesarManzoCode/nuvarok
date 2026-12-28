//! Los números y las formas de la interfaz V4L2 (`videodev2.h`), para x86-64.

use controlador::familias::camara::{Control, Empaquetado, Formato, OrdenBayer};

const fn orden(sentido: u32, numero: u32, largo: u32) -> u32 {
    sentido << 30 | largo << 16 | (b'V' as u32) << 8 | numero
}
const DA: u32 = 2;
const TOMA: u32 = 1;
const AMBOS: u32 = 3;

pub const QUERYCAP: u32 = orden(DA, 0, 104);
pub const ENUM_FMT: u32 = orden(AMBOS, 2, 64);
pub const G_FMT: u32 = orden(AMBOS, 4, 208);
pub const S_FMT: u32 = orden(AMBOS, 5, 208);
pub const REQBUFS: u32 = orden(AMBOS, 8, 20);
pub const QUERYBUF: u32 = orden(AMBOS, 9, 88);
pub const QBUF: u32 = orden(AMBOS, 15, 88);
pub const DQBUF: u32 = orden(AMBOS, 17, 88);
pub const STREAMON: u32 = orden(TOMA, 18, 4);
pub const STREAMOFF: u32 = orden(TOMA, 19, 4);
pub const G_PARM: u32 = orden(AMBOS, 21, 204);
pub const S_PARM: u32 = orden(AMBOS, 22, 204);
pub const ENUMINPUT: u32 = orden(AMBOS, 26, 80);
pub const G_CTRL: u32 = orden(AMBOS, 27, 8);
pub const S_CTRL: u32 = orden(AMBOS, 28, 8);
pub const QUERYCTRL: u32 = orden(AMBOS, 36, 68);
pub const QUERYMENU: u32 = orden(AMBOS, 37, 44);
pub const G_INPUT: u32 = orden(DA, 38, 4);
pub const S_INPUT: u32 = orden(AMBOS, 39, 4);
pub const TRY_FMT: u32 = orden(AMBOS, 64, 208);
pub const G_PRIORITY: u32 = orden(DA, 67, 4);
pub const S_PRIORITY: u32 = orden(TOMA, 68, 4);
pub const G_EXT_CTRLS: u32 = orden(AMBOS, 71, 32);
pub const S_EXT_CTRLS: u32 = orden(AMBOS, 72, 32);
pub const TRY_EXT_CTRLS: u32 = orden(AMBOS, 73, 32);
pub const ENUM_FRAMESIZES: u32 = orden(AMBOS, 74, 44);
pub const ENUM_FRAMEINTERVALS: u32 = orden(AMBOS, 75, 52);
pub const QUERY_EXT_CTRL: u32 = orden(AMBOS, 103, 232);

pub const CAPTURA: u32 = 1;
pub const MMAP: u32 = 1;
pub const SIN_ENTRELAZAR: u32 = 1;
pub const CAP_CAPTURA: u32 = 0x0000_0001;
pub const CAP_FLUJO: u32 = 0x0400_0000;
pub const CAP_DE_APARATO: u32 = 0x8000_0000;
pub const BUF_MAPEADO: u32 = 0x0001;
pub const BUF_EN_COLA: u32 = 0x0002;
pub const BUF_HECHO: u32 = 0x0004;
pub const BUF_ERROR: u32 = 0x0040;
pub const BUF_MARCA_MONOTONICA: u32 = 0x2000;
pub const COLOR_JPEG: u32 = 7;
pub const COLOR_SRGB: u32 = 8;
pub const FORMATO_COMPRIMIDO: u32 = 1;
pub const ENTRADA_CAMARA: u32 = 2;
pub const CAP_TIEMPO_POR_CUADRO: u32 = 0x1000;
pub const PRIORIDAD_INTERACTIVA: u32 = 2;

pub const TIPO_ENTERO: u32 = 1;
pub const TIPO_LOGICO: u32 = 2;
pub const TIPO_MENU: u32 = 3;
pub const SOLO_LECTURA: u32 = 0x0004;
pub const SIGUIENTE: u32 = 0x8000_0000;

const USUARIO: u32 = 0x0098_0900;
const DE_CAMARA: u32 = 0x009a_0900;

/// El identificador V4L2 de cada control que lo tiene.
pub const CONTROLES: [(Control, u32); 27] = [
    (Control::Brillo, USUARIO),
    (Control::Contraste, USUARIO + 1),
    (Control::Saturacion, USUARIO + 2),
    (Control::Tono, USUARIO + 3),
    (Control::BalanceAutomatico, USUARIO + 12),
    (Control::BalanceRojo, USUARIO + 14),
    (Control::BalanceAzul, USUARIO + 15),
    (Control::Gamma, USUARIO + 16),
    (Control::GananciaAutomatica, USUARIO + 18),
    (Control::Ganancia, USUARIO + 19),
    (Control::FrecuenciaRed, USUARIO + 24),
    (Control::TonoAutomatico, USUARIO + 25),
    (Control::BalanceBlancos, USUARIO + 26),
    (Control::Nitidez, USUARIO + 27),
    (Control::Contraluz, USUARIO + 28),
    (Control::ModoExposicion, DE_CAMARA + 1),
    (Control::Exposicion, DE_CAMARA + 2),
    (Control::PrioridadExposicion, DE_CAMARA + 3),
    (Control::Panoramica, DE_CAMARA + 8),
    (Control::Inclinacion, DE_CAMARA + 9),
    (Control::Enfoque, DE_CAMARA + 10),
    (Control::EnfoqueRelativo, DE_CAMARA + 11),
    (Control::EnfoqueAutomatico, DE_CAMARA + 12),
    (Control::Zoom, DE_CAMARA + 13),
    (Control::ZoomContinuo, DE_CAMARA + 15),
    (Control::Privacidad, DE_CAMARA + 16),
    (Control::Iris, DE_CAMARA + 17),
];

/// `V4L2_CID_EXPOSURE_AUTO`: el índice del menú y el modo de la familia.
pub const EXPOSICION: [(i64, i64, &str); 4] =
    [(0, 2, "Auto Mode"), (1, 1, "Manual Mode"), (2, 4, "Shutter Priority Mode"), (3, 8, "Aperture Priority Mode")];
pub const FRECUENCIAS: [&str; 4] = ["Disabled", "50 Hz", "60 Hz", "Auto"];

const fn cuatro(c: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*c)
}

/// El código de cuatro letras de un formato; `None` si V4L2 no lo nombra.
pub fn codigo(f: Formato) -> Option<u32> {
    Some(match f {
        Formato::Yuy2 => cuatro(b"YUYV"),
        Formato::Uyvy => cuatro(b"UYVY"),
        Formato::Nv12 => cuatro(b"NV12"),
        Formato::Nv21 => cuatro(b"NV21"),
        Formato::I420 => cuatro(b"YU12"),
        Formato::Yv12 => cuatro(b"YV12"),
        Formato::Rgb24 => cuatro(b"RGB3"),
        Formato::Bgr24 => cuatro(b"BGR3"),
        Formato::Bgrx32 => cuatro(b"XR24"),
        Formato::Gris8 => cuatro(b"GREY"),
        Formato::Gris16 { bits: 10 } => cuatro(b"Y10 "),
        Formato::Gris16 { bits: 12 } => cuatro(b"Y12 "),
        Formato::Gris16 { bits: 16 } => cuatro(b"Y16 "),
        Formato::Gris16 { .. } => return None,
        Formato::Profundidad16 => cuatro(b"Z16 "),
        Formato::Mjpeg => cuatro(b"MJPG"),
        Formato::H264 => cuatro(b"H264"),
        Formato::H265 => cuatro(b"HEVC"),
        Formato::Bayer { orden, bits, empaquetado } => {
            use Empaquetado::{Mipi, Suelto};
            use OrdenBayer::{Bggr, Gbrg, Grbg, Rggb};
            let cual = match orden {
                Bggr => 0,
                Gbrg => 1,
                Grbg => 2,
                Rggb => 3,
                OrdenBayer::Mono => return None,
            };
            let tabla: [&[u8; 4]; 4] = match (bits, empaquetado) {
                (8, Suelto | Mipi) => [b"BA81", b"GBRG", b"GRBG", b"RGGB"],
                (10, Suelto) => [b"BG10", b"GB10", b"BA10", b"RG10"],
                (10, Mipi) => [b"pBAA", b"pGAA", b"pgAA", b"pRAA"],
                (12, Suelto) => [b"BG12", b"GB12", b"BA12", b"RG12"],
                (12, Mipi) => [b"pBCC", b"pGCC", b"pgCC", b"pRCC"],
                _ => return None,
            };
            cuatro(tabla[cual])
        }
        Formato::Otro(c) => c,
    })
}
