//! Con qué color se enciende una pantalla: lo que se pide, lo que declara el
//! monitor y lo que aguantan la salida y el chip. `Automatica` y cero bits
//! dejan probar de mejor a peor; lo que se pide de forma expresa se cumple o se
//! rechaza diciendo por qué.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::{Codificacion, Colorimetria, Encender, Modo, TipoConector, Transferencia};
use controlador::{Causa, Fallo};
use pantalla::edid::Edid;
use pantalla::enlace::{self, Capacidades as CapacidadesDp};

use crate::chip::Dce;
use crate::color::{Color, HDMI_SIN_ALEATORIZAR_KHZ};
use crate::ordenes::modo_senal;
use crate::pantallas::mismos_tiempos;
use crate::salidas;
use crate::tablas::Camino;

/// Lo que puede llevar el cable por el lado de la gráfica.
const TMDS_POLARIS_KHZ: u32 = 600_000;
const DVI_SIMPLE_KHZ: u32 = 165_000;
const DVI_DOBLE_KHZ: u32 = 330_000;
const DAC_KHZ: u32 = 400_000;

/// La salida de la que se trata.
pub struct Destino<'a> {
    pub senal: u8,
    pub camino: &'a Camino,
    pub edid: Option<&'a Edid>,
    pub dce: Dce,
    /// En DisplayPort: lo que puede el monitor y si lee la colorimetría del
    /// paquete VSC.
    pub dp: Option<(CapacidadesDp, bool)>,
}

fn no(texto: &str) -> Fallo {
    Fallo::nuevo(Causa::NoSoportado, texto)
}

/// El modo se puede mandar solo en YCbCr 4:2:0.
fn solo_420(edid: Option<&Edid>, m: &Modo) -> bool {
    edid.is_some_and(|e| {
        !e.modos().iter().any(|d| mismos_tiempos(d, m)) && e.modos_420().iter().any(|d| mismos_tiempos(d, m))
    })
}

/// El color con el que se enciende `m`, o por qué no se puede con lo pedido.
pub fn color(d: &Destino<'_>, m: &Modo, pedido: &Encender) -> Result<Color, Fallo> {
    let bits: Vec<u8> = match pedido.bits {
        0 if pedido.hdr.is_some() => alloc::vec![10, 8],
        0 => alloc::vec![8],
        8 => alloc::vec![8],
        10 => alloc::vec![10],
        n => return Err(Fallo::nuevo(Causa::NoSoportado, format!("{n} bits por color no salen de este bloque de pantalla"))),
    };
    let codificaciones: Vec<Codificacion> = match pedido.codificacion {
        Codificacion::Automatica if solo_420(d.edid, m) => alloc::vec![Codificacion::Ycc420],
        // Si RGB no cabe en el cable, 4:2:0 lo parte por la mitad.
        Codificacion::Automatica => alloc::vec![Codificacion::Rgb, Codificacion::Ycc420],
        otra => alloc::vec![otra],
    };
    let mut primero = None;
    for &b in &bits {
        for &c in &codificaciones {
            match probar(d, m, pedido, b, c) {
                Ok(color) => return Ok(color),
                Err(f) => {
                    primero.get_or_insert(f);
                }
            }
        }
    }
    Err(primero.unwrap_or_else(|| no("no queda ningún formato de color que probar")))
}

fn probar(d: &Destino<'_>, m: &Modo, pedido: &Encender, bits: u8, codificacion: Codificacion) -> Result<Color, Fallo> {
    let hdmi = d.senal == modo_senal::HDMI;
    let dp = d.senal == modo_senal::DP;
    let cta = d.edid.map(|e| &e.cta);

    if bits > 8 {
        let admite = if hdmi {
            cta.and_then(|c| c.hdmi).is_some_and(|h| h.color_10_bits)
        } else if dp {
            d.edid.is_some_and(|e| e.bits_por_color >= 10)
        } else {
            false
        };
        if !admite {
            return Err(no("el monitor o la conexión no admiten 10 bits por color"));
        }
    }

    match codificacion {
        Codificacion::Automatica | Codificacion::Rgb => {
            if solo_420(d.edid, m) {
                return Err(no("el monitor solo admite este modo en YCbCr 4:2:0"));
            }
        }
        Codificacion::Ycc444 | Codificacion::Ycc422 => {
            let declarado = cta.is_some_and(|c| {
                if codificacion == Codificacion::Ycc444 { c.ycbcr_444 } else { c.ycbcr_422 }
            });
            if !(hdmi || dp) || !declarado {
                return Err(no("el monitor o la conexión no admiten ese muestreo YCbCr"));
            }
        }
        Codificacion::Ycc420 => {
            if !hdmi || d.dce != Dce::V112 {
                return Err(no("YCbCr 4:2:0 solo sale por HDMI en Polaris y Vega M"));
            }
            if !d.edid.is_some_and(|e| e.modos_420().iter().any(|x| mismos_tiempos(x, m))) {
                return Err(no("el monitor no declara este modo en YCbCr 4:2:0"));
            }
            if bits > 8 || m.entrelazado || m.ancho % 2 != 0 || m.h_total % 2 != 0 {
                return Err(no("4:2:0 va en 8 bits, sin entrelazar y con anchos pares"));
            }
        }
    }

    let ycbcr = !matches!(codificacion, Codificacion::Automatica | Codificacion::Rgb);
    let colorimetria = match pedido.colorimetria {
        // RGB en sRGB o en la norma del modo es lo de siempre.
        Colorimetria::Bt601 | Colorimetria::Bt709 if !ycbcr => Colorimetria::Normal,
        Colorimetria::Normal if ycbcr => {
            if m.alto <= 576 { Colorimetria::Bt601 } else { Colorimetria::Bt709 }
        }
        otra => otra,
    };
    if matches!(colorimetria, Colorimetria::Bt2020 | Colorimetria::DciP3) {
        // Los dos bytes del bloque de colorimetría del EDID.
        let declarado = cta.and_then(|c| c.colorimetria).is_some_and(|c| match colorimetria {
            Colorimetria::DciP3 => c.1 & 0x80 != 0,
            _ if ycbcr => c.0 & 0x40 != 0,
            _ => c.0 & 0x80 != 0,
        });
        if !(hdmi || dp) || !declarado || (ycbcr && colorimetria == Colorimetria::DciP3) {
            return Err(no("el monitor no declara esa colorimetría, o no va con este muestreo"));
        }
        if dp && !d.dp.as_ref().is_some_and(|c| c.1) {
            return Err(no("el monitor DisplayPort no lee la colorimetría del paquete VSC"));
        }
    }

    if let Some(h) = pedido.hdr {
        let curva = match h.transferencia {
            Transferencia::Pq => 4,
            Transferencia::Hlg => 8,
        };
        if !(hdmi || dp) || !cta.and_then(|c| c.hdr).is_some_and(|x| x.curvas & curva != 0) {
            return Err(no("el monitor o la conexión no admiten esa curva HDR"));
        }
    }

    // Un televisor que no deja elegir el rango toma los modos de la norma como
    // limitados.
    let limitado = hdmi && !ycbcr && m.vic > 1 && !d.edid.is_some_and(Edid::rango_completo_elegible);
    let color = Color {
        bits,
        codificacion: if codificacion == Codificacion::Automatica { Codificacion::Rgb } else { codificacion },
        colorimetria,
        hdr: pedido.hdr,
        limitado,
    };
    reloj(d, m, &color)?;
    Ok(color)
}

/// Que el reloj del modo, con ese color, salga por la conexión.
pub fn reloj(d: &Destino<'_>, m: &Modo, color: &Color) -> Result<(), Fallo> {
    let tope = match d.senal {
        modo_senal::DP => {
            let Some((capacidades, _)) = &d.dp else {
                return Err(Fallo::protocolo("no se leyó el DPCD del monitor"));
            };
            let limites = salidas::limites_dp(d.camino.hbr2);
            if enlace::candidatos(capacidades, &limites, m.reloj_khz, color.bpp_16(), false).is_empty() {
                return Err(Fallo::nuevo(
                    Causa::NoSoportado,
                    format!(
                        "ningún enlace DisplayPort alcanza para {} kHz a {} bits: {}",
                        m.reloj_khz,
                        color.bits,
                        capacidades.describir()
                    ),
                ));
            }
            return Ok(());
        }
        modo_senal::HDMI => {
            let fuente = if d.dce == Dce::V112 { TMDS_POLARIS_KHZ } else { HDMI_SIN_ALEATORIZAR_KHZ };
            let monitor = d.edid.map_or(DVI_SIMPLE_KHZ, Edid::reloj_tmds_maximo_khz);
            let scdc = d.edid.is_some_and(|e| e.cta.hdmi_forum.is_some_and(|f| f.scdc));
            if scdc { fuente.min(monitor) } else { fuente.min(monitor).min(HDMI_SIN_ALEATORIZAR_KHZ) }
        }
        modo_senal::DVI if d.camino.doble_enlace && d.camino.tipo == TipoConector::Dvi => DVI_DOBLE_KHZ,
        modo_senal::DVI => DVI_SIMPLE_KHZ,
        _ => DAC_KHZ,
    };
    let cable = color.cable_khz(m.reloj_khz, d.senal == modo_senal::HDMI);
    if cable > tope {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            format!("{cable} kHz no salen por esta conexión (hasta {tope} kHz)"),
        ));
    }
    Ok(())
}
