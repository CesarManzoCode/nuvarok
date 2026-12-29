//! Lo que llega del chip: descriptores de recepción (16 o 24 bytes útiles, seis
//! palabras), las medidas de la banda base y los informes del microcontrolador.
//! Todo largo y posición viene del aparato y se comprueba.

use controlador::familias::wifi::Ancho;

use crate::bus::Recibido;
use crate::chip::{Chip, Variante};

/// Bytes del descriptor de recepción en USB y SDIO.
const DESC: usize = 24;

pub(crate) struct Cabecera {
    pub crc: bool,
    pub icv: bool,
    pub seguridad: u8,
    /// El chip no la descifró aunque iba cifrada.
    pub sin_descifrar: bool,
    pub macid: u8,
    pub agregada: bool,
    /// Primera de su A-MPDU (solo lo dicen los descriptores cortos).
    pub primera: bool,
    /// En los informes: 0 es una trama.
    pub informe: u8,
    /// Número de tasa del chip.
    pub tasa: u8,
    pub ancho40: bool,
    pub tsf: u32,
}

pub(crate) enum Parte<'a> {
    Trama { c: Cabecera, fisica: &'a [u8], datos: &'a [u8] },
    /// Un mensaje del microcontrolador (C2H).
    Mandato(&'a [u8]),
    /// Cómo le fue a una trama del 8188E que pidió su acuse.
    Acuse(Acuse),
    /// El informe de reintentos del 8188E y qué estaciones trae.
    Informe(&'a [u8], u64),
}

/// Bytes del informe de una trama; el descriptor no dice su largo.
const LARGO_ACUSE: usize = 8;

pub(crate) struct Acuse {
    pub macid: u8,
    pub acusada: bool,
    pub reintentos: u8,
}

impl Acuse {
    fn leer(d: &[u8]) -> Option<Acuse> {
        let (&marcas, &quien, &veces) = (d.first()?, d.get(1)?, d.get(2)?);
        // El bit 7 dice que es de una trama que lo pidió.
        (marcas & 0x80 != 0).then_some(Acuse { macid: quien & 0x3f, acusada: quien & 0x40 != 0, reintentos: veces & 0x3f })
    }
}

struct Desc {
    c: Cabecera,
    largo: usize,
    info: usize,
    corrimiento: usize,
    fisica: bool,
    paquetes: u32,
    validas: u64,
}

fn bits(v: u32, desde: u32, cuantos: u32) -> u32 {
    (v >> desde) & ((1u32 << cuantos) - 1)
}

fn descriptor(chip: Chip, w: &[u32; 6]) -> Desc {
    // Los chips de descriptor de envío largo usan también el de recepción largo.
    let largo = chip.desc_nuevo();
    let (informe, tasa, ancho40, macid, primera, paquetes) = if largo {
        (bits(w[2], 28, 1), bits(w[3], 0, 7), bits(w[4], 4, 2) == 1, bits(w[1], 0, 7), 0, 0)
    } else {
        (bits(w[3], 14, 2), bits(w[3], 0, 6), bits(w[3], 9, 1) == 1, bits(w[1], 0, 5), bits(w[1], 15, 1), bits(w[2], 16, 8))
    };
    let de_una = chip == Chip::R8188E && informe == 1;
    Desc {
        largo: if de_una { LARGO_ACUSE } else { bits(w[0], 0, 14) as usize },
        info: bits(w[0], 16, 4) as usize * 8,
        corrimiento: bits(w[0], 24, 2) as usize,
        fisica: bits(w[0], 26, 1) != 0,
        paquetes,
        validas: u64::from(w[4]) | (u64::from(w[5]) << 32),
        c: Cabecera {
            crc: bits(w[0], 14, 1) != 0,
            icv: bits(w[0], 15, 1) != 0,
            seguridad: bits(w[0], 20, 3) as u8,
            sin_descifrar: bits(w[0], 27, 1) != 0,
            macid: macid as u8,
            agregada: bits(w[1], if largo { 15 } else { 14 }, 1) != 0,
            primera: primera != 0,
            informe: informe as u8,
            tasa: tasa as u8,
            ancho40,
            tsf: w[5],
        },
    }
}

fn palabras(b: &[u8]) -> Option<[u32; 6]> {
    let b = b.get(..DESC)?;
    let mut w = [0u32; 6];
    for (w, c) in w.iter_mut().zip(b.chunks_exact(4)) {
        *w = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
    }
    Some(w)
}

/// El contenido que sigue al descriptor.
fn entregar<'a>(chip: Chip, d: Desc, cuerpo: &'a [u8], f: &mut impl FnMut(Parte<'a>)) -> bool {
    if d.c.informe != 0 {
        // En los cortos, 2 es el informe de reintentos; los demás no traen nada
        // que sirva. En los largos es un mensaje del microcontrolador.
        let Some(datos) = cuerpo.get(..d.largo) else { return false };
        if d.validas != 0 && d.c.informe == 2 {
            f(Parte::Informe(datos, d.validas));
        } else if d.c.informe == 1 && chip == Chip::R8188E {
            if let Some(a) = Acuse::leer(datos) {
                f(Parte::Acuse(a));
            }
        } else if d.c.informe == 1 {
            f(Parte::Mandato(datos));
        }
        return true;
    }
    let inicio = d.info.saturating_add(d.corrimiento);
    let (Some(previo), Some(datos)) = (cuerpo.get(..d.info), cuerpo.get(inicio..inicio.saturating_add(d.largo))) else {
        return false;
    };
    let fisica = if d.fisica { previo } else { &[] };
    f(Parte::Trama { c: d.c, fisica, datos });
    true
}

/// Recorre lo recibido. Devuelve `false` si algo venía mal formado.
pub(crate) fn partir<'a>(v: &Variante, r: &'a Recibido, mut f: impl FnMut(Parte<'a>)) -> bool {
    match r {
        Recibido::Trama { desc, datos } => entregar(v.chip, descriptor(v.chip, desc), datos, &mut f),
        Recibido::Bloque(bloque) => {
            let corto = !v.chip.desc_nuevo();
            // Los cortos se alinean a 128 y dicen cuántos vienen juntos.
            let alineado = if corto && v.bus == crate::bus::TipoBus::Usb { 128 } else { 8 };
            let mut desde = 0usize;
            let mut faltan = None;
            while let Some(w) = bloque.get(desde..).and_then(palabras) {
                let d = descriptor(v.chip, &w);
                if d.largo == 0 {
                    break;
                }
                let faltan = faltan.get_or_insert(if corto { d.paquetes.max(1) } else { u32::MAX });
                let total = DESC.saturating_add(d.info).saturating_add(d.corrimiento).saturating_add(d.largo);
                let Some(cuerpo) = bloque.get(desde + DESC..) else { return false };
                if !entregar(v.chip, d, cuerpo, &mut f) {
                    return false;
                }
                *faltan = faltan.saturating_sub(1);
                if *faltan == 0 {
                    break;
                }
                desde = desde.saturating_add(total.next_multiple_of(alineado));
            }
            true
        }
    }
}

/// Intensidad de una trama CCK según el informe del control de ganancia: cada
/// chip tiene su tabla de escalones del amplificador de entrada.
fn senal_cck(v: &Variante, tipo_agc_alto: bool, informe: u8) -> i32 {
    let lna = usize::from(informe >> 5);
    let vga = i32::from(informe & 0x1f);
    match v.chip {
        Chip::R8192C | Chip::R8723A => {
            let resto = i32::from(informe & 0x3e);
            match informe & 0xc0 {
                0xc0 => -46 - resto,
                0x80 => -26 - resto,
                0x40 => -12 - resto,
                _ => 16 - resto,
            }
        }
        Chip::R8188E => {
            let base = if v.corte >= 8 {
                [17, -1, -13, -29, -32, -35, -38, -41]
            } else {
                [29, 20, 12, 3, -6, -15, -24, -33]
            };
            base[lna & 7] - 2 * vga
        }
        Chip::R8188F => match lna {
            7 if vga <= 27 => -100 + 2 * (27 - vga),
            7 => -100,
            5 => -74 + 2 * (21 - vga),
            3 => -60 + 2 * (20 - vga),
            1 => -44 + 2 * (19 - vga),
            _ => 0,
        },
        Chip::R8723B => match lna {
            6 => -34 - 2 * vga,
            4 => -14 - 2 * vga,
            1 => 6 - 2 * vga,
            0 => 16 - 2 * vga,
            _ => 0,
        },
        Chip::R8192E => {
            let base = if tipo_agc_alto {
                [24, 18, 13, -4, -11, -18, -31, -36]
            } else {
                [15, 9, -10, -21, -23, -27, -43, -44]
            };
            base[lna & 7] - 2 * vga
        }
    }
}

/// Señal en dBm, si la trae, e intervalo de guarda corto.
pub(crate) fn medidas(v: &Variante, tipo_agc_alto: bool, fisica: &[u8], tasa: u8) -> (i8, bool) {
    let dbm = if tasa < 4 {
        fisica.get(5).map(|&i| senal_cck(v, tipo_agc_alto, i))
    } else {
        fisica.get(4).map(|&p| i32::from(p >> 1) - 110)
    };
    let corto = fisica.get(27).is_some_and(|b| b & 0x02 != 0);
    (dbm.unwrap_or(0).clamp(-127, 0) as i8, corto)
}

pub(crate) fn ancho(ancho40: bool, ht: bool) -> Ancho {
    match (ancho40, ht) {
        (true, _) => Ancho::M40,
        (false, true) => Ancho::M20,
        (false, false) => Ancho::M20SinHt,
    }
}
