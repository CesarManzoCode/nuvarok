//! La compresión del cable (DSC): cuántos compresores de la tubería hacen
//! falta y sus registros. Los parámetros los calcula `pantalla::dsc`. Solo RGB.

use alloc::format;

use controlador::fallo::Fallo;
use pantalla::dsc::{self, Admite, Color, Parametros, Pedido};

use crate::chip::Chip;
use crate::mmio::Mmio;
use crate::tiempos;

/// Los bits comprimidos que se prueban, de mejor a peor, en dieciseisavos.
pub const BPP_16: [u16; 3] = [12 * 16, 10 * 16, 8 * 16];

/// Los de Intel llegan a líneas de memoria de 13 bits y cortes de 5120.
const LINEA_BITS: u8 = 13;
const ANCHO_DE_CORTE: u32 = 5120;
/// Lo que un corte de un monitor descomprime, en kHz de píxel.
const CORTE_KHZ: u32 = 340_000;

/// Un flujo comprimido ya calculado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compresion {
    pub parametros: Parametros,
    /// Compresores de la tubería en uso: 1 o 2.
    pub motores: u8,
}

/// Desde qué pantalla hay compresores (Ice Lake) y en qué transcodificador: en
/// Ice Lake la tubería A solo comprime para el panel.
pub fn hay(chip: &Chip, trans: u32, tuberia: u8) -> bool {
    chip.pantalla >= 12 || chip.pantalla == 11 && (trans == tiempos::TRANS_EDP || tuberia != 0)
}

/// La forma de comprimir `ancho` por `alto` a `bpp_16` que admiten el monitor
/// (`declara`: DPCD 0x060) y la gráfica. `cdclk_khz`: cada compresor hace un
/// píxel por ciclo.
#[allow(clippy::too_many_arguments)]
pub fn planear(chip: &Chip, declara: &[u8; 16], ancho: u32, alto: u32, pixel_khz: u32, bits: u8, bpp_16: u16, cdclk_khz: Option<u32>) -> Result<Compresion, Fallo> {
    let mut admite = Admite::leer(declara).ok_or_else(|| Fallo::no_soportado("DSC: el monitor no descomprime"))?;
    admite.linea_bits = admite.linea_bits.min(LINEA_BITS);
    if chip.pantalla < 14 {
        admite.menor = admite.menor.min(1);
    }
    if admite.bpp_16_maximo != 0 && bpp_16 > admite.bpp_16_maximo {
        return Err(Fallo::no_soportado("DSC: el monitor no admite tantos bits comprimidos"));
    }
    let tope = if admite.corte_ancho_maximo == 0 { ANCHO_DE_CORTE } else { admite.corte_ancho_maximo.min(ANCHO_DE_CORTE) };
    let minimo = ancho.div_ceil(tope.max(1)).max(pixel_khz.div_ceil(CORTE_KHZ));
    // Con un solo compresor el reloj de píxel no puede pasar del CDCLK.
    let motores_minimos = if cdclk_khz.is_some_and(|c| pixel_khz > c) { 2 } else { 1 };
    let cortes = [1u8, 2, 4]
        .into_iter()
        .find(|&n| u32::from(n) >= minimo && admite.cortes.contains(&n) && ancho % u32::from(n) == 0 && (n >= 2 || motores_minimos == 1))
        .ok_or_else(|| Fallo::no_soportado(&format!("DSC: hacen falta {minimo} cortes y el monitor hace {:?} (la gráfica, hasta 4)", admite.cortes)))?;
    let motores = if cortes >= 2 { 2 } else { 1 };
    // Cortes de 108 líneas o más que dividan el alto.
    let corte_alto = (108..=alto).step_by(2).find(|h| alto % h == 0).unwrap_or(2);
    let pedido = Pedido { ancho, alto, color: Color::Rgb, bits, bpp_16, cortes, corte_alto };
    Ok(Compresion { parametros: dsc::parametros(&admite, &pedido)?, motores })
}

/// Dónde están los registros de un compresor: los de tubería o, en Ice Lake,
/// los del panel.
struct Motor {
    pps: u32,
    /// Los registros 12 en adelante van corridos en los del panel.
    hueco: bool,
    umbrales: u32,
    tramos: u32,
}

fn motor(chip: &Chip, trans: u32, tuberia: u8, n: u8) -> Motor {
    if chip.pantalla < 12 && trans == tiempos::TRANS_EDP {
        let base = 0x6_b200 + u32::from(n) * 0x800;
        Motor { pps: base, hueco: true, umbrales: base + 0x30, tramos: base + 0x40 }
    } else {
        let base = 0x7_8000 + u32::from(tuberia) * 0x200 + u32::from(n) * 0x100;
        Motor { pps: base + 0x70, hueco: false, umbrales: base + 0x54, tramos: base + 0x08 }
    }
}

/// Los dos registros de control del partidor de flujo.
fn control(chip: &Chip, trans: u32, tuberia: u8) -> u32 {
    if chip.pantalla < 12 && trans == tiempos::TRANS_EDP { 0x6_7400 } else { 0x7_8000 + u32::from(tuberia) * 0x200 }
}

/// Programa los compresores y los pone en la tubería. Antes de encender el
/// transcodificador.
pub fn encender(m: &Mmio, chip: &Chip, trans: u32, tuberia: u8, c: &Compresion) {
    let p = &c.parametros;
    let n = u32::from(c.motores.clamp(1, 2));
    let ancho = u32::from(p.ancho) / n;
    let rgb = u32::from(p.color == Color::Rgb);
    let mut pps = [0u32; 19];
    pps[0] = u32::from(p.mayor & 0xf)
        | u32::from(p.menor & 0xf) << 4
        | u32::from(p.bits & 0xf) << 8
        | u32::from(p.linea_bits & 0xf) << 12
        | u32::from(p.prediccion) << 16
        | rgb << 17
        | u32::from(p.menor == 2) << 20;
    pps[1] = u32::from(p.bpp_16 & 0x3ff);
    pps[2] = ancho << 16 | u32::from(p.alto);
    pps[3] = u32::from(p.corte_ancho) << 16 | u32::from(p.corte_alto);
    pps[4] = u32::from(p.retraso_descompresor) << 16 | u32::from(p.retraso_inicial & 0x3ff);
    pps[5] = u32::from(p.escala_baja & 0xfff) << 16 | u32::from(p.escala_sube);
    pps[6] = u32::from(p.escala_inicial & 0x3f)
        | u32::from(p.primera_linea & 0x1f) << 8
        | u32::from(p.plano_minimo & 0x1f) << 16
        | u32::from(p.plano_maximo & 0x1f) << 24;
    pps[7] = u32::from(p.otras_lineas) << 16 | u32::from(p.corte_desvio);
    pps[8] = u32::from(p.desplazamiento_inicial) << 16 | u32::from(p.desplazamiento_final);
    // Tamaño del modelo 8192, factor de borde 6 y desvíos objetivo 3 y 3.
    pps[9] = 6 << 16 | 8192;
    let limite = u32::from(p.limite_cuantizador & 0x1f);
    pps[10] = limite | limite << 8 | 3 << 16 | 3 << 20;
    pps[16] = u32::from(p.trozo) | (ancho / u32::from(p.corte_ancho.max(1))) << 16 | (u32::from(p.alto) / u32::from(p.corte_alto.max(1))) << 20;
    pps[17] = u32::from(p.segunda_linea.0 & 0x1f) << 27;
    pps[18] = u32::from(p.segunda_linea.1) << 16 | u32::from(p.segunda_linea.2);

    let mut umbrales = [0u32; 4];
    for (i, u) in p.umbrales.iter().enumerate() {
        umbrales[i / 4] |= u32::from(*u) << (8 * (i % 4));
    }
    let mut tramos = [0u32; 8];
    for (i, (minimo, maximo, desvio)) in p.tramos.iter().enumerate() {
        let v = u32::from(*desvio as u8 & 0x3f) << 10 | u32::from(*maximo & 0x1f) << 5 | u32::from(*minimo & 0x1f);
        tramos[i / 2] |= v << (16 * (i % 2));
    }

    for k in 0..c.motores.clamp(1, 2) {
        let r = motor(chip, trans, tuberia, k);
        for (i, v) in pps.iter().enumerate() {
            let usado = i <= 10 || i == 16 || i >= 17 && chip.pantalla >= 14;
            if usado {
                let lugar = if r.hueco && i >= 12 { i + 12 } else { i };
                m.escribir(r.pps + lugar as u32 * 4, *v);
            }
        }
        for (i, v) in umbrales.iter().enumerate() {
            m.escribir(r.umbrales + i as u32 * 4, *v);
        }
        for (i, v) in tramos.iter().enumerate() {
            m.escribir(r.tramos + i as u32 * 4, *v);
        }
    }
    let ctl = control(chip, trans, tuberia);
    let dos = c.motores >= 2;
    // Con dos compresores la línea se parte entre ambos y se vuelve a juntar.
    m.escribir(ctl, if dos { 1 << 30 } else { 0 });
    m.escribir(ctl + 4, 1 << 31 | if dos { 1 << 15 } else { 0 });
}

pub fn apagar(m: &Mmio, chip: &Chip, trans: u32, tuberia: u8) {
    let ctl = control(chip, trans, tuberia);
    m.escribir(ctl, 0);
    m.escribir(ctl + 4, 0);
}
