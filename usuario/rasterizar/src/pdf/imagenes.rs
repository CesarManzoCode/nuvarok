//! Las imágenes de PDF (§8.9): sus muestras, el arreglo `Decode`, las máscaras de
//! recorte y las suaves. JBIG2 y JPEG 2000 no se leen.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::colores::{self, Espacio};
use super::documento::{Datos, Documento};
use super::objetos::{Dicc, Objeto};
use crate::imagen::{Imagen, pixeles, reservar};
use crate::{fax, jpeg};

/// Las muestras sin convertir: `componentes` por píxel, ya a un número cada una.
struct Muestrario {
    ancho: u32,
    alto: u32,
    componentes: usize,
    /// El valor más alto que puede tener una muestra.
    maximo: u32,
    valores: Valores,
}

enum Valores {
    Bytes(Vec<u8>),
    /// Empaquetadas, con cada fila en bytes enteros.
    Bits { datos: Vec<u8>, bits: u32, por_fila: usize },
}

impl Muestrario {
    fn en(&self, x: u32, y: u32, k: usize) -> u32 {
        match &self.valores {
            Valores::Bytes(d) => {
                let i = (y as usize * self.ancho as usize + x as usize) * self.componentes + k;
                d.get(i).map_or(0, |&v| u32::from(v))
            }
            Valores::Bits { datos, bits, por_fila } => {
                let bits = *bits as usize;
                let p = (x as usize * self.componentes + k) * bits;
                let fila = y as usize * por_fila;
                if bits == 16 {
                    return datos.get(fila + p / 8..fila + p / 8 + 2).map_or(0, |b| u32::from(b[0]) << 8 | u32::from(b[1]));
                }
                let b = datos.get(fila + p / 8).copied().unwrap_or(0);
                u32::from(b >> (8 - bits - p % 8)) & ((1 << bits) - 1)
            }
        }
    }
}

fn clave<'a>(d: &'a Dicc, larga: &str, corta: &str) -> Option<&'a Objeto> {
    d.obtener(larga).or_else(|| d.obtener(corta))
}

fn muestras(doc: &Documento, d: &Dicc, datos: Datos, componentes: usize, mascara: bool) -> Result<Muestrario, String> {
    let entero = |a: &str, b: &str| clave(d, a, b).map(|o| doc.resolver(o)).and_then(|o| o.entero());
    let ancho = u32::try_from(entero("Width", "W").unwrap_or(0)).unwrap_or(0);
    let alto = u32::try_from(entero("Height", "H").unwrap_or(0)).unwrap_or(0);
    let n = pixeles(ancho, alto)?;
    let bits = if mascara { 1 } else { entero("BitsPerComponent", "BPC").unwrap_or(8) as u32 };
    match &datos.imagen {
        Some((filtro, p)) => match filtro.as_str() {
            "DCTDecode" | "DCT" => {
                let j = jpeg::descodificar(&datos.bytes)?;
                pixeles(j.ancho, j.alto)?;
                let componentes = usize::from(j.componentes);
                Ok(Muestrario { ancho: j.ancho, alto: j.alto, componentes, maximo: 255, valores: Valores::Bytes(j.datos) })
            }
            "CCITTFaxDecode" | "CCF" => {
                let entero = |k: &str, def: i64| p.obtener(k).and_then(Objeto::entero).unwrap_or(def);
                let si = |k: &str, def: bool| match p.obtener(k) {
                    Some(Objeto::Logico(b)) => *b,
                    _ => def,
                };
                let parametros = fax::Parametros {
                    k: entero("K", 0),
                    alineado: si("EncodedByteAlign", false),
                    columnas: entero("Columns", 1728).clamp(0, 1 << 16) as usize,
                    filas: entero("Rows", 0).clamp(0, 1 << 20) as usize,
                    fin_de_bloque: si("EndOfBlock", true),
                    negro_es_1: si("BlackIs1", false),
                };
                let por_fila = parametros.columnas.div_ceil(8);
                let v = fax::descodificar(&datos.bytes, &parametros, por_fila.saturating_mul(alto as usize))?;
                Ok(Muestrario { ancho, alto, componentes: 1, maximo: 1, valores: Valores::Bits { datos: v, bits: 1, por_fila } })
            }
            otro => Err(format!("una imagen con el filtro {otro}, que no se sabe abrir")),
        },
        None => {
            if !matches!(bits, 1 | 2 | 4 | 8 | 16) || componentes == 0 {
                return Err(format!("una imagen de {bits} bits por muestra"));
            }
            n.checked_mul(componentes).filter(|&t| t <= 1 << 29).ok_or_else(|| String::from("imagen demasiado grande"))?;
            let por_fila = (ancho as usize * componentes * bits as usize).div_ceil(8);
            let maximo = (1u32 << bits) - 1;
            let valores = if bits == 8 {
                Valores::Bytes(datos.bytes)
            } else {
                Valores::Bits { datos: datos.bytes, bits, por_fila }
            };
            Ok(Muestrario { ancho, alto, componentes, maximo, valores })
        }
    }
}

/// Una máscara (suave o de recorte) como opacidad, a las medidas dadas.
fn opacidad(doc: &Documento, o: &Objeto, ancho: u32, alto: u32, recorte: bool) -> Result<Vec<u8>, String> {
    let Objeto::Flujo(f) = o else { return Err(String::from("máscara de imagen dañada")) };
    let m = muestras(doc, &f.dicc, doc.datos(f)?, 1, recorte)?;
    let decode = f.dicc.obtener("Decode").map(|o| doc.numeros(o)).unwrap_or_default();
    let (a, b) = match decode[..] {
        [a, b] => (a, b),
        _ => (0.0, 1.0),
    };
    let mut salida = reservar(pixeles(ancho, alto)?)?;
    for y in 0..alto {
        let ym = (u64::from(y) * u64::from(m.alto) / u64::from(alto)) as u32;
        for x in 0..ancho {
            let xm = (u64::from(x) * u64::from(m.ancho) / u64::from(ancho)) as u32;
            let v = a + f64::from(m.en(xm, ym, 0)) / f64::from(m.maximo) * (b - a);
            // En la máscara de recorte el 0 pinta; en la suave es transparente.
            let v = if recorte { if v < 0.5 { 1.0 } else { 0.0 } } else { v };
            salida[y as usize * ancho as usize + x as usize] = crate::numeros::a_byte(v);
        }
    }
    Ok(salida)
}

/// Una imagen lista para ponerla. `tinta`: el color con que pinta una máscara.
pub fn leer(doc: &Documento, d: &Dicc, datos: Datos, recursos: &Dicc, tinta: [u8; 3]) -> Result<Imagen, String> {
    let es_mascara = matches!(clave(d, "ImageMask", "IM").map(|o| doc.resolver(o)), Some(Objeto::Logico(true)));
    let jpx = datos.imagen.as_ref().is_some_and(|(f, _)| f == "JPXDecode");
    if jpx {
        return Err(String::from("una imagen JPEG 2000, que no se sabe abrir"));
    }
    let espacio = if es_mascara {
        Espacio::Gris
    } else {
        match clave(d, "ColorSpace", "CS") {
            Some(cs) => colores::leer(doc, cs, recursos, 0)?,
            None => Espacio::Gris,
        }
    };
    let m = muestras(doc, d, datos, espacio.componentes(), es_mascara)?;
    let decode = clave(d, "Decode", "D").map(|o| doc.numeros(o)).unwrap_or_default();
    // Un JPEG manda en sus componentes si el diccionario no cuadra.
    let espacio = if !es_mascara && espacio.componentes() != m.componentes {
        match m.componentes {
            1 => Espacio::Gris,
            4 => Espacio::Cmyk,
            _ => Espacio::Rgb,
        }
    } else {
        espacio
    };
    let bits = 32 - m.maximo.leading_zeros();
    let decode = if decode.len() >= 2 * m.componentes { decode } else { espacio.descodificar_base(bits) };
    let (w, h) = (m.ancho, m.alto);
    let n = pixeles(w, h)?;
    let gris = !es_mascara && matches!(espacio, Espacio::Gris);
    let mut img = Imagen::nueva(w, h, if gris { 1 } else { 3 })?;
    let valor = |k: usize, v: u32| {
        let (a, b) = (decode.get(2 * k).copied().unwrap_or(0.0), decode.get(2 * k + 1).copied().unwrap_or(1.0));
        a + f64::from(v) / f64::from(m.maximo) * (b - a)
    };
    if es_mascara {
        let mut alfa = reservar(n)?;
        for y in 0..h {
            for x in 0..w {
                let i = y as usize * w as usize + x as usize;
                alfa[i] = if valor(0, m.en(x, y, 0)) < 0.5 { 255 } else { 0 };
                img.datos[i * 3..i * 3 + 3].copy_from_slice(&tinta);
            }
        }
        img.alfa = Some(alfa);
        return Ok(img);
    }
    // Las de una componente se convierten con una tabla.
    let tabla: Vec<[u8; 3]> = if m.componentes == 1 && m.maximo <= 255 {
        (0..=m.maximo).map(|v| espacio.a_rgb(&[valor(0, v)])).collect()
    } else {
        Vec::new()
    };
    // El recorte por color (`Mask` como lista de intervalos de muestras).
    let mascara = clave(d, "Mask", "Mask").map(|o| doc.resolver(o));
    let claves: Vec<u32> = match &mascara {
        Some(Objeto::Lista(l)) => l.iter().map(|v| v.entero().unwrap_or(0).max(0) as u32).collect(),
        _ => Vec::new(),
    };
    let mut alfa = if claves.len() >= 2 * m.componentes { Some(reservar(n)?) } else { None };
    let mut actual = [0u32; 32];
    let mut anterior = ([u32::MAX; 32], [0u8; 3]);
    let mut comps = [0.0f64; 32];
    let cuantas = m.componentes.min(32);
    let directa = m.maximo == 255
        && ((gris && decode[0] == 0.0 && decode[1] == 1.0)
            || (matches!(espacio, Espacio::Rgb) && decode[..6] == [0.0, 1.0, 0.0, 1.0, 0.0, 1.0]));
    for y in 0..h {
        for x in 0..w {
            let i = y as usize * w as usize + x as usize;
            for (k, v) in actual.iter_mut().enumerate().take(cuantas) {
                *v = m.en(x, y, k);
            }
            let color = if directa {
                if gris { [actual[0] as u8; 3] } else { [actual[0] as u8, actual[1] as u8, actual[2] as u8] }
            } else if !tabla.is_empty() {
                tabla[actual[0].min(m.maximo) as usize]
            } else if actual[..cuantas] == anterior.0[..cuantas] {
                anterior.1
            } else {
                for k in 0..cuantas {
                    comps[k] = valor(k, actual[k]);
                }
                let c = espacio.a_rgb(&comps[..cuantas]);
                anterior.0 = actual;
                anterior.1 = c;
                c
            };
            if gris {
                img.datos[i] = color[0];
            } else {
                img.datos[i * 3..i * 3 + 3].copy_from_slice(&color);
            }
            if let Some(a) = &mut alfa {
                let fuera = (0..cuantas).any(|k| actual[k] < claves[2 * k] || actual[k] > claves[2 * k + 1]);
                a[i] = if fuera { 255 } else { 0 };
            }
        }
    }
    let suave = d.obtener("SMask").map(|o| doc.resolver(o));
    match (suave, mascara) {
        (Some(s @ Objeto::Flujo(_)), _) => alfa = Some(opacidad(doc, &s, w, h, false)?),
        (_, Some(s @ Objeto::Flujo(_))) => alfa = Some(opacidad(doc, &s, w, h, true)?),
        _ => {}
    }
    img.alfa = alfa;
    Ok(img)
}
