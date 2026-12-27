//! Los espacios de color de PDF (§8.6) llevados a RGB.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use super::documento::Documento;
use super::funciones::{self, Funcion};
use super::objetos::{Dicc, Objeto};
use crate::color;

pub enum Espacio {
    Gris,
    Rgb,
    Cmyk,
    Lab { blanco: [f64; 3], rango: [f64; 4] },
    Indexado { base: Rc<Espacio>, maximo: usize, tabla: Vec<u8> },
    /// `Separation` y `DeviceN`.
    Tintas { n: usize, alterno: Box<Espacio>, tinte: Funcion },
    /// `Separation All`: todas las tintas a la vez.
    Todas,
    /// `Separation None`: no pinta nada.
    Nada,
    Patron(Option<Rc<Espacio>>),
}

impl Espacio {
    pub fn componentes(&self) -> usize {
        match self {
            Espacio::Gris | Espacio::Indexado { .. } | Espacio::Todas | Espacio::Nada => 1,
            Espacio::Rgb | Espacio::Lab { .. } => 3,
            Espacio::Cmyk => 4,
            Espacio::Tintas { n, .. } => *n,
            Espacio::Patron(base) => base.as_ref().map_or(0, |b| b.componentes()),
        }
    }

    /// El color con que empieza el espacio (§8.6.8).
    pub fn inicial(&self) -> Vec<f64> {
        match self {
            Espacio::Cmyk => alloc::vec![0.0, 0.0, 0.0, 1.0],
            Espacio::Tintas { n, .. } => alloc::vec![1.0; *n],
            Espacio::Todas | Espacio::Nada => alloc::vec![1.0],
            e => alloc::vec![0.0; e.componentes()],
        }
    }

    /// El `Decode` de una imagen en este espacio cuando no trae uno.
    pub fn descodificar_base(&self, bits: u32) -> Vec<f64> {
        match self {
            Espacio::Indexado { .. } => alloc::vec![0.0, ((1u32 << bits.min(16)) - 1) as f64],
            Espacio::Lab { rango, .. } => alloc::vec![0.0, 100.0, rango[0], rango[1], rango[2], rango[3]],
            e => [0.0, 1.0].repeat(e.componentes()),
        }
    }

    pub fn a_rgb(&self, c: &[f64]) -> [u8; 3] {
        let v = |i: usize| c.get(i).copied().unwrap_or(0.0);
        match self {
            Espacio::Gris => color::de_gris(v(0)),
            Espacio::Rgb => color::de_rgb(v(0), v(1), v(2)),
            Espacio::Cmyk => color::de_cmyk(v(0), v(1), v(2), v(3)),
            Espacio::Lab { blanco, rango } => {
                color::de_lab(v(0), v(1).clamp(rango[0], rango[1]), v(2).clamp(rango[2], rango[3]), *blanco)
            }
            Espacio::Indexado { base, maximo, tabla } => {
                let i = (v(0).max(0.0) as usize).min(*maximo);
                let n = base.componentes().max(1);
                // La tabla va en bytes que cubren el rango de la base.
                let rango = base.descodificar_base(8);
                let comps: Vec<f64> = (0..n)
                    .map(|k| {
                        let b = f64::from(tabla.get(i * n + k).copied().unwrap_or(0)) / 255.0;
                        let (a, z) = (rango.get(2 * k).copied().unwrap_or(0.0), rango.get(2 * k + 1).copied().unwrap_or(1.0));
                        a + b * (z - a)
                    })
                    .collect();
                base.a_rgb(&comps)
            }
            Espacio::Tintas { alterno, tinte, .. } => {
                let mut salida = Vec::new();
                tinte.evaluar(c, &mut salida);
                alterno.a_rgb(&salida)
            }
            Espacio::Todas => color::de_gris(1.0 - v(0)),
            Espacio::Nada => [255, 255, 255],
            Espacio::Patron(base) => base.as_ref().map_or([128, 128, 128], |b| b.a_rgb(c)),
        }
    }
}

fn por_nombre(n: &str) -> Option<Espacio> {
    Some(match n {
        "DeviceGray" | "G" | "CalGray" => Espacio::Gris,
        "DeviceRGB" | "RGB" | "CalRGB" => Espacio::Rgb,
        "DeviceCMYK" | "CMYK" | "CalCMYK" => Espacio::Cmyk,
        "Pattern" => Espacio::Patron(None),
        _ => return None,
    })
}

/// Lee un espacio de color; `recursos` resuelve los nombres propios.
pub fn leer(doc: &Documento, o: &Objeto, recursos: &Dicc, hondura: u32) -> Result<Espacio, String> {
    let mal = || String::from("espacio de color dañado");
    if hondura > 6 {
        return Err(mal());
    }
    let o = doc.resolver(o);
    if let Some(n) = o.nombre() {
        let definidos = doc.de(recursos, "ColorSpace");
        let propio = definidos.dicc().and_then(|d| d.obtener(n));
        return match (por_nombre(n), propio) {
            (Some(e), _) => Ok(e),
            (None, Some(p)) => leer(doc, p, recursos, hondura + 1),
            _ => Err(alloc::format!("espacio de color desconocido: {n}")),
        };
    }
    let l = o.lista().ok_or_else(mal)?;
    let familia = l.first().map(|f| doc.resolver(f)).unwrap_or_default();
    let familia = familia.nombre().ok_or_else(mal)?;
    let parte = |i: usize| l.get(i).map(|o| doc.resolver(o)).unwrap_or_default();
    Ok(match familia {
        "ICCBased" => {
            let p = parte(1);
            match p.dicc().map(|d| doc.de(d, "N")).and_then(|n| n.entero()) {
                Some(1) => Espacio::Gris,
                Some(4) => Espacio::Cmyk,
                _ => Espacio::Rgb,
            }
        }
        "Lab" => {
            let p = parte(1);
            let d = p.dicc().ok_or_else(mal)?;
            let blanco = doc.numeros(&doc.de(d, "WhitePoint"));
            let blanco = match blanco[..] {
                [x, y, z] => [x, y, z],
                _ => [0.9505, 1.0, 1.089],
            };
            let rango = match doc.numeros(&doc.de(d, "Range"))[..] {
                [a, b, c, e] if b >= a && e >= c => [a, b, c, e],
                _ => [-100.0, 100.0, -100.0, 100.0],
            };
            Espacio::Lab { blanco, rango }
        }
        "Indexed" | "I" => {
            let base = leer(doc, &parte(1), recursos, hondura + 1)?;
            let maximo = parte(2).entero().unwrap_or(0).clamp(0, 255) as usize;
            let tabla = match parte(3) {
                Objeto::Cadena(c) => c.to_vec(),
                t => doc.contenido(&t)?,
            };
            Espacio::Indexado { base: Rc::new(base), maximo, tabla }
        }
        "Separation" | "DeviceN" => {
            let nombres = parte(1);
            let n = nombres.lista().map_or(1, <[Objeto]>::len);
            match nombres.nombre() {
                Some("All") => return Ok(Espacio::Todas),
                Some("None") => return Ok(Espacio::Nada),
                _ => {}
            }
            if n == 0 || n > 32 {
                return Err(mal());
            }
            let alterno = leer(doc, &parte(2), recursos, hondura + 1)?;
            let tinte = funciones::leer(doc, &parte(3), 0)?;
            Espacio::Tintas { n, alterno: Box::new(alterno), tinte }
        }
        "Pattern" => match l.get(1) {
            Some(base) => Espacio::Patron(Some(Rc::new(leer(doc, base, recursos, hondura + 1)?))),
            None => Espacio::Patron(None),
        },
        n => por_nombre(n).ok_or_else(|| alloc::format!("espacio de color desconocido: {n}"))?,
    })
}
