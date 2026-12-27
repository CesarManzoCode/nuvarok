//! La imagen que dejó el firmware, leída de lo que la pantalla tiene puesto
//! ahora: sus registros en uso son un espejo de los métodos de sus canales.

use controlador::familias::video::Formato;
use controlador::pci::mmio::Registros;

use crate::chip::Generacion;
use crate::imagen::nucleo::Tiempos;
use crate::imagen::ventana::Imagen;

/// El núcleo en uso.
const NUCLEO: usize = 0x68_8000;

/// Las cabezas que tiene el chip, un bit cada una.
pub fn cabezas(r: &Registros) -> u32 {
    r.leer32(0x61_0060) & 0xff
}

/// Lo que muestra una cabeza.
#[derive(Clone, Copy, Debug)]
pub struct Puesta {
    pub modo: controlador::familias::video::Modo,
    pub bits: u8,
    /// Sale en RGB o en otra cosa.
    pub ycc: bool,
    pub imagen: Option<Imagen>,
}

fn formato(v: u32) -> Option<Formato> {
    Some(match v & 0xff {
        0xe8 => Formato::Rgb565,
        0xe6 => Formato::Xrgb8888,
        0xcf => Formato::Argb8888,
        0xf9 => Formato::Xbgr8888,
        0xd5 => Formato::Abgr8888,
        0xdf => Formato::Xrgb2101010,
        0xd1 => Formato::Xbgr2101010,
        _ => return None,
    })
}

fn mitades(v: u32) -> (u32, u32) {
    (v & 0x7fff, v >> 16 & 0x7fff)
}

/// `None` si la cabeza está apagada o lo que dice no tiene sentido.
pub fn leer(r: &Registros, g: Generacion, cabeza: u32, memoria: u64) -> Option<Puesta> {
    let directo = g >= Generacion::Gb20x;
    let en = NUCLEO + 0x2000 + cabeza as usize * if directo { 0x800 } else { 0x400 };
    let lee = |m: usize| r.leer32(en + m);
    let t = Tiempos {
        total: mitades(lee(0x64)),
        fin_sinc: mitades(lee(0x68)),
        fin_blanqueo: mitades(lee(0x6c)),
        inicio_blanqueo: mitades(lee(0x70)),
    };
    let alto = if directo { u64::from(lee(0xc0) & 0xf) << 31 } else { 0 };
    let hz = alto | u64::from(lee(0x0c) & 0x7fff_ffff);
    let mut modo = t.modo((hz / 1000) as u32);
    if hz == 0 || modo.ancho == 0 || modo.alto == 0 || modo.h_total <= modo.ancho || modo.v_total <= modo.alto {
        return None;
    }
    let salida = lee(0x04);
    modo.h_positivo = salida & 1 << 2 == 0;
    modo.v_positivo = salida & 1 << 3 == 0;
    let bits = match salida >> 4 & 0xf {
        1 => 6,
        5 => 10,
        _ => 8,
    };
    let imagen = (0..8).find_map(|v| imagen(r, directo, cabeza, v, memoria));
    Some(Puesta { modo, bits, ycc: lee(0) & 3 != 0, imagen })
}

/// La superficie de una ventana de esa cabeza, si es lineal y cabe en la memoria.
fn imagen(r: &Registros, directo: bool, cabeza: u32, ventana: usize, memoria: u64) -> Option<Imagen> {
    if r.leer32(NUCLEO + 0x1000 + ventana * 0x80) & 0xf != cabeza {
        return None;
    }
    let en = 0x69_0800 + ventana * 0x1000;
    let lee = |m: usize| r.leer32(en + m);
    let direccion = if directo {
        let bajo = lee(0x670);
        // Encendida, lineal y en la memoria de video.
        if bajo & 0xf != 1 << 2 | 1 {
            return None;
        }
        u64::from(lee(0x658)) << 32 | u64::from(bajo & !0xf)
    } else {
        if lee(0x240) == 0 || lee(0x228) & 1 << 4 == 0 {
            return None;
        }
        u64::from(lee(0x260)) << 8
    };
    let (ancho, alto) = (lee(0x224) & 0xffff, lee(0x224) >> 16);
    let paso = (lee(0x230) & 0x1fff) << 6;
    let formato = formato(lee(0x22c))?;
    let largo = u64::from(paso) * u64::from(alto);
    let sirve = largo != 0 && paso >= ancho * formato.bytes() && direccion.checked_add(largo).is_some_and(|f| f <= memoria);
    sirve.then_some(Imagen { direccion, ancho, alto, paso, formato })
}
