//! Cómo van los píxeles por el cable: bits por color, RGB o YCbCr, rango y
//! HDR, y los registros de la tubería y del codificador que lo dicen. También
//! el entrelazado, que se pone en el mismo buffer de líneas. Fuentes: `I-088`.

use controlador::familias::video::{Codificacion, Colorimetria, MetadatosHdr};

use crate::chip::Dce;
use crate::mmio::Mmio;
use crate::modo::{base_crtc, base_dig};

/// Buffer de líneas: profundidad y entrelazado (`DATA_FORMAT` en DCE 6).
const LB_DATA_FORMAT: u32 = 0x1ac0;
const DENORM_CONTROL: u32 = 0x1a50;
const OUTPUT_CSC_CONTROL: u32 = 0x1a3c;
/// Seis registros seguidos: tres filas de cuatro coeficientes, de a dos.
const OUTPUT_CSC_C11_C12: u32 = 0x1a3d;
/// La matriz la dan los coeficientes y no una de las hechas.
const CSC_PROPIA: u32 = 4;
const FMT_BIT_DEPTH_CONTROL: u32 = 0x1bf2;
const FMT_CONTROL: u32 = 0x1bee;
/// Uno por formateador, seguidos (solo DCE 11.2).
const FMT_MEMORY0_CONTROL: u32 = 0x1888;
const DP_PIXEL_FORMAT_DCE8: u32 = 0x1cc1;
const DP_PIXEL_FORMAT_DCE10: u32 = 0x4aa1;
const DP_MSA_MISC_DCE8: u32 = 0x1cc5;
const DP_MSA_MISC_DCE10: u32 = 0x4aa6;
/// En el segundo byte de la cabecera del flujo: la colorimetría va en el VSC.
const MISC1_COLOR_POR_VSC: u32 = 1 << 6;
const DIG_FE_CNTL_DCE8: u32 = 0x1c00;
const DIG_FE_CNTL_DCE10: u32 = 0x4a00;

/// Matrices de RGB a la salida, por filas en el orden de los canales de salida
/// (Cr, Y, Cb; o R, G, B), en coma fija con 13 bits de fracción y el
/// desplazamiento al final.
type Matriz = [u16; 12];

const RGB_LIMITADO: Matriz = [0x1b60, 0, 0, 0x200, 0, 0x1b60, 0, 0x200, 0, 0, 0x1b60, 0x200];
const YCBCR_601: Matriz =
    [0x0e00, 0xf447, 0xfdb9, 0x1000, 0x082f, 0x1012, 0x031f, 0x0200, 0xfb47, 0xf6b9, 0x0e00, 0x1000];
const YCBCR_709: Matriz =
    [0x0e00, 0xf349, 0xfeb7, 0x1000, 0x05d2, 0x1394, 0x01fa, 0x0200, 0xfccb, 0xf535, 0x0e00, 0x1000];
/// BT.2020, calculada como las otras dos: Kr 0,2627 y Kb 0,0593, con 219/256
/// para la luma y 224/256 para las diferencias.
const YCBCR_2020: Matriz =
    [0x0e00, 0xf320, 0xfee0, 0x1000, 0x0731, 0x128f, 0x01a0, 0x0200, 0xfc17, 0xf5e9, 0x0e00, 0x1000];

/// Lo que se manda por el cable. `codificacion` nunca es `Automatica`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    /// 8 o 10 por color.
    pub bits: u8,
    pub codificacion: Codificacion,
    pub colorimetria: Colorimetria,
    pub hdr: Option<MetadatosHdr>,
    /// RGB de rango limitado: televisores que no dejan pedir el completo.
    pub limitado: bool,
}

impl Default for Color {
    fn default() -> Color {
        Color {
            bits: 8,
            codificacion: Codificacion::Rgb,
            colorimetria: Colorimetria::Normal,
            hdr: None,
            limitado: false,
        }
    }
}

impl Color {
    /// Bits por píxel en un enlace DisplayPort, en dieciseisavos.
    pub fn bpp_16(&self) -> u32 {
        let componentes = if self.codificacion == Codificacion::Ycc422 { 2 } else { 3 };
        u32::from(self.bits) * componentes * 16
    }

    /// El reloj de caracteres que sale por el cable para un reloj de píxel. En
    /// HDMI los 10 bits lo suben en 5/4 (en 4:2:2 caben sin subirlo) y 4:2:0 lo
    /// parte por la mitad.
    pub fn cable_khz(&self, pixel_khz: u32, hdmi: bool) -> u32 {
        if !hdmi {
            return pixel_khz;
        }
        let base = if self.es_420() { pixel_khz / 2 } else { pixel_khz };
        if self.profundo() { base.saturating_mul(u32::from(self.bits)) / 8 } else { base }
    }

    /// Lleva el color profundo de HDMI.
    pub fn profundo(&self) -> bool {
        self.bits > 8 && matches!(self.codificacion, Codificacion::Rgb | Codificacion::Ycc444)
    }

    pub fn es_420(&self) -> bool {
        self.codificacion == Codificacion::Ycc420
    }

    pub fn es_ycbcr(&self) -> bool {
        matches!(self.codificacion, Codificacion::Ycc444 | Codificacion::Ycc422 | Codificacion::Ycc420)
    }

    /// BT.2020 y P3 no caben en la cabecera del flujo de DisplayPort.
    pub fn por_vsc(&self) -> bool {
        matches!(self.colorimetria, Colorimetria::Bt2020 | Colorimetria::DciP3)
    }

    /// El paquete VSC de DisplayPort que dice codificación, colorimetría y
    /// bits (revisión 5).
    pub fn paquete_vsc(&self) -> ([u8; 4], [u8; 32]) {
        let codificacion: u8 = match self.codificacion {
            Codificacion::Ycc444 => 1,
            Codificacion::Ycc422 => 2,
            Codificacion::Ycc420 => 3,
            _ => 0,
        };
        let colorimetria: u8 = match (self.es_ycbcr(), self.colorimetria) {
            (false, Colorimetria::Bt2020) => 6,
            (false, Colorimetria::DciP3) => 4,
            (false, _) => 0,
            (true, Colorimetria::Bt601) => 0,
            (true, Colorimetria::Bt2020) => 7,
            (true, _) => 1,
        };
        let mut datos = [0u8; 32];
        datos[16] = codificacion << 4 | colorimetria;
        datos[17] = if self.bits > 8 { 2 } else { 1 } | u8::from(self.es_ycbcr() || self.limitado) << 7;
        ([0, 0x07, 0x05, 0x13], datos)
    }

    fn es_709(&self) -> bool {
        !matches!(self.colorimetria, Colorimetria::Bt601)
    }

    fn matriz(&self) -> Option<&'static Matriz> {
        if !self.es_ycbcr() {
            return self.limitado.then_some(&RGB_LIMITADO);
        }
        Some(match self.colorimetria {
            Colorimetria::Bt601 => &YCBCR_601,
            Colorimetria::Bt2020 => &YCBCR_2020,
            _ => &YCBCR_709,
        })
    }
}

/// Conversión de color a la salida de una tubería. Va después de cargar la gama,
/// que deja la tubería en RGB de 8 bits.
pub fn tuberia(mmio: &Mmio, dce: Dce, crtc: u8, color: &Color) {
    let b = base_crtc(dce, crtc);
    match color.matriz() {
        Some(m) => {
            for (n, par) in (0u32..).zip(m.chunks_exact(2)) {
                mmio.escribir(b + OUTPUT_CSC_C11_C12 + n, u32::from(par[0]) | u32::from(par[1]) << 16);
            }
            mmio.escribir(b + OUTPUT_CSC_CONTROL, CSC_PROPIA);
        }
        None => mmio.escribir(b + OUTPUT_CSC_CONTROL, 0),
    }
    if color.bits > 8 {
        // La tabla de color entrega 1023/1024.
        mmio.escribir(b + DENORM_CONTROL, 3);
        // Buffer de líneas de 30 bits con expansión (DCE 6 lo trae fijo).
        if dce != Dce::V6 {
            mmio.cambiar(b + LB_DATA_FORMAT, 3 | 1 << 2, 1 << 2);
        }
    }
}

/// El formateador de la tubería: a cuántos bits recorta y con qué muestreo
/// entrega. No se llama para los paneles en 8 bits, que quedan como los puso
/// el BIOS.
pub fn formateador(mmio: &Mmio, dce: Dce, crtc: u8, color: &Color) {
    let b = base_crtc(dce, crtc);
    // Recorte encendido, a 8 (1) o a 10 bits (2).
    let profundidad = if color.bits > 8 { 2 } else { 1 };
    mmio.escribir(b + FMT_BIT_DEPTH_CONTROL, 1 | profundidad << 4);
    let formato = match color.codificacion {
        Codificacion::Ycc422 => 1 << 16,
        // Muestreo 4:2:0 sin recortar las diferencias.
        Codificacion::Ycc420 => 2 << 16 | 2 << 18 | 1 << 21,
        _ => 0,
    };
    mmio.cambiar(b + FMT_CONTROL, 0x3f_0000, formato);
    if color.es_420() {
        // La memoria de 4:2:0 se enciende y su salida alimenta al formateador.
        let memoria = FMT_MEMORY0_CONTROL + u32::from(crtc);
        let fuente = mmio.leer(memoria) & 7;
        mmio.cambiar(b + FMT_CONTROL, 7 << 24, fuente << 24);
        mmio.cambiar(memoria, 3 << 4, 0);
    }
}

/// Lo que el codificador DisplayPort anuncia de cada píxel.
pub fn atributos_dp(mmio: &Mmio, dce: Dce, dig: u8, color: &Color) {
    let registro = if dce < Dce::V10 { DP_PIXEL_FORMAT_DCE8 } else { DP_PIXEL_FORMAT_DCE10 } + base_dig(dce, dig);
    let codificacion = match color.codificacion {
        Codificacion::Ycc422 => 1,
        Codificacion::Ycc444 => 2,
        _ => 0,
    };
    let rango = u32::from(!color.es_ycbcr() && color.limitado);
    let norma = u32::from(color.es_ycbcr() && color.es_709());
    let profundidad = if color.bits > 8 { 2 } else { 1 };
    mmio.cambiar(
        registro,
        7 | 1 << 8 | 1 << 16 | 7 << 24,
        codificacion | rango << 8 | norma << 16 | profundidad << 24,
    );
    let misc = if dce < Dce::V10 { DP_MSA_MISC_DCE8 } else { DP_MSA_MISC_DCE10 } + base_dig(dce, dig);
    mmio.cambiar(misc, MISC1_COLOR_POR_VSC, if color.por_vsc() { MISC1_COLOR_POR_VSC } else { 0 });
}

/// Lo que el codificador TMDS necesita saber del muestreo.
pub fn atributos_tmds(mmio: &Mmio, dce: Dce, dig: u8, color: &Color) {
    let registro = if dce < Dce::V10 { DIG_FE_CNTL_DCE8 } else { DIG_FE_CNTL_DCE10 } + base_dig(dce, dig);
    let muestreo = u32::from(color.codificacion == Codificacion::Ycc422);
    mmio.cambiar(registro, 1 << 28 | 3 << 30, muestreo << 28);
}

/// Modo entrelazado o progresivo en el buffer de líneas de una tubería.
pub fn entrelazado(mmio: &Mmio, dce: Dce, crtc: u8, si: bool) {
    let bit = if dce == Dce::V6 { 1 } else { 1 << 3 };
    mmio.cambiar(base_crtc(dce, crtc) + LB_DATA_FORMAT, bit, if si { bit } else { 0 });
}

const HDMI_CONTROL_DCE8: u32 = 0x1c0c;
const HDMI_CONTROL_DCE10: u32 = 0x4a09;
/// Por encima de este reloj de caracteres HDMI va aleatorizado y con el reloj
/// del cable a un cuarto.
pub const HDMI_SIN_ALEATORIZAR_KHZ: u32 = 340_000;

/// El motor HDMI de un codificador: color profundo y aleatorizado. Va antes de
/// encender el transmisor.
pub fn hdmi(mmio: &Mmio, dce: Dce, dig: u8, color: &Color, cable_khz: u32) {
    let registro = if dce < Dce::V10 { HDMI_CONTROL_DCE8 } else { HDMI_CONTROL_DCE10 } + base_dig(dce, dig);
    let mut valor = 0;
    if color.profundo() {
        // Encendido y profundidad 30 (1).
        valor |= 1 << 24 | 1 << 28;
    }
    let mut mascara = 1 << 24 | 3 << 28;
    if dce >= Dce::V11 {
        mascara |= 1 << 1 | 1 << 2;
        if cable_khz > HDMI_SIN_ALEATORIZAR_KHZ {
            valor |= 1 << 1 | 1 << 2;
        }
    }
    mmio.cambiar(registro, mascara, valor);
}
