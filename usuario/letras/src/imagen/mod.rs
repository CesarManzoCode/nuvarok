//! Imágenes: PNG y APNG, JPEG, GIF, WebP (con pérdida, sin pérdida y animado), BMP
//! y SVG, a píxeles ARGB. Todo dato es ajeno: medidas, cuadros y memoria tienen
//! tope y ningún error tira el proceso.

mod bmp;
mod gif;
mod png;
mod svg;
mod vp8;
mod vp8_tablas;
mod vp8l;
mod webp;

use alloc::string::String;
use alloc::vec::Vec;

use rasterizar::jpeg;

/// Lo más que mide una imagen por lado y en píxeles.
const MAX_LADO: u32 = 16_384;
const MAX_PIXELES: usize = 32 << 20;
/// Lo más que ocupan juntos los cuadros de una animación, y cuántos.
const MAX_TOTAL: usize = 64 << 20;
const MAX_CUADROS: usize = 1024;

pub struct Cuadro {
    /// ARGB sin premultiplicar.
    pub pixeles: Vec<u32>,
    /// Cuánto se ve; 0 en una imagen quieta.
    pub ms: u32,
}

pub struct Imagenes {
    pub ancho: u32,
    pub alto: u32,
    pub cuadros: Vec<Cuadro>,
}

impl Imagenes {
    fn quieta(ancho: u32, alto: u32, pixeles: Vec<u32>) -> Imagenes {
        Imagenes { ancho, alto, cuadros: alloc::vec![Cuadro { pixeles, ms: 0 }] }
    }
}

/// El número de píxeles de unas medidas que se admiten.
fn medidas(ancho: u32, alto: u32) -> Result<usize, String> {
    let n = (ancho as usize).checked_mul(alto as usize);
    n.filter(|&n| n > 0 && n <= MAX_PIXELES && ancho <= MAX_LADO && alto <= MAX_LADO)
        .ok_or_else(|| alloc::format!("una imagen de {}×{} píxeles no se abre", ancho, alto))
}

/// `n` píxeles transparentes, o el porqué no.
fn lienzo(n: usize) -> Result<Vec<u32>, String> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| String::from("sin memoria para la imagen"))?;
    v.resize(n, 0);
    Ok(v)
}

/// Añade un cuadro si cabe; `false` si ya no.
fn agregar(cuadros: &mut Vec<Cuadro>, lienzo_de: &[u32], ms: u32) -> bool {
    if cuadros.len() >= MAX_CUADROS || (cuadros.len() + 1).saturating_mul(lienzo_de.len()) > MAX_TOTAL {
        return false;
    }
    let mut pixeles = Vec::new();
    if pixeles.try_reserve_exact(lienzo_de.len()).is_err() {
        return false;
    }
    pixeles.extend_from_slice(lienzo_de);
    cuadros.push(Cuadro { pixeles, ms });
    true
}

fn de_jpeg(datos: &[u8]) -> Result<Imagenes, String> {
    // Las medidas, antes de que el descodificador reserve nada.
    let mut p = 2;
    while p + 9 <= datos.len() && datos[p] == 0xFF {
        let marca = datos[p + 1];
        if marca == 0xFF {
            p += 1;
            continue;
        }
        if matches!(marca, 0xC0..=0xC2) {
            let de = |i: usize| u32::from(u16::from_be_bytes([datos[i], datos[i + 1]]));
            medidas(de(p + 7), de(p + 5))?;
            break;
        }
        p += 2 + usize::from(u16::from_be_bytes([datos[p + 2], datos[p + 3]]));
    }
    let j = jpeg::descodificar(datos)?;
    let n = medidas(j.ancho, j.alto)?;
    let mut pixeles = lienzo(n)?;
    let c = usize::from(j.componentes).max(1);
    for (p, m) in pixeles.iter_mut().zip(j.datos.chunks_exact(c)) {
        let rgb = match *m {
            [g] => [g, g, g],
            [r, g, b] => [r, g, b],
            [c, m, y, k] => {
                // Los CMYK de Adobe vienen invertidos.
                let de = |v: u8| if j.adobe { u32::from(v) } else { 255 - u32::from(v) };
                [c, m, y].map(|v| (de(v) * de(k) / 255) as u8)
            }
            _ => [0; 3],
        };
        *p = 0xFF00_0000 | u32::from(rgb[0]) << 16 | u32::from(rgb[1]) << 8 | u32::from(rgb[2]);
    }
    Ok(Imagenes::quieta(j.ancho, j.alto, pixeles))
}

/// Abre una imagen de cualquiera de los formatos, reconociéndolo por su principio.
pub fn abrir(datos: &[u8]) -> Result<Imagenes, String> {
    if datos.starts_with(b"\x89PNG") {
        png::abrir(datos)
    } else if datos.starts_with(&[0xFF, 0xD8]) {
        de_jpeg(datos)
    } else if datos.starts_with(b"GIF8") {
        gif::abrir(datos)
    } else if datos.starts_with(b"RIFF") && datos.get(8..12) == Some(b"WEBP") {
        webp::abrir(datos)
    } else if datos.starts_with(b"BM") {
        bmp::abrir(datos)
    } else if svg::parece(datos) {
        svg::abrir(datos, None)
    } else {
        Err(String::from("no es PNG, JPEG, GIF, WebP, BMP ni SVG"))
    }
}

/// Un SVG dibujado a `ancho` × `alto` (sin deformarlo, centrado).
pub fn abrir_svg(datos: &[u8], ancho: u32, alto: u32) -> Result<Imagenes, String> {
    svg::abrir(datos, Some((ancho, alto)))
}

/// Un PNG a (ancho, alto, ARGB): lo de los emoji.
pub(crate) fn png_argb(datos: &[u8]) -> Result<(u32, u32, Vec<u32>), String> {
    png::quieta(datos)
}

/// Los píxeles de origen (y su peso) que forman el píxel `i` de `nuevo` sobre `viejo`:
/// por área al reducir y bilineal al ampliar. Los pesos suman lo que devuelve.
fn pesos(i: u64, viejo: u64, nuevo: u64, mut cada: impl FnMut(usize, u64)) -> u64 {
    if nuevo < viejo {
        let (desde, hasta) = (i * viejo, (i + 1) * viejo);
        for s in desde / nuevo..hasta.div_ceil(nuevo).min(viejo) {
            let p = hasta.min((s + 1) * nuevo) - desde.max(s * nuevo);
            cada(s as usize, p);
        }
        return viejo;
    }
    let total = 2 * nuevo;
    let centro = ((2 * i + 1) * viejo).saturating_sub(nuevo);
    let s = (centro / total).min(viejo - 1);
    let resto = centro % total;
    cada(s as usize, total - resto);
    cada((s + 1).min(viejo - 1) as usize, resto);
    total
}

/// Cambia de medidas unos píxeles ARGB (sin premultiplicar). Vacío si no se puede.
pub fn escalar(pixeles: &[u32], ancho: u32, alto: u32, nuevo_ancho: u32, nuevo_alto: u32) -> Vec<u32> {
    let (Ok(n), Ok(m)) = (medidas(ancho, alto), medidas(nuevo_ancho, nuevo_alto)) else { return Vec::new() };
    if pixeles.len() < n {
        return Vec::new();
    }
    let (w, h, nw, nh) = (ancho as usize, alto as usize, nuevo_ancho as usize, nuevo_alto as usize);
    let Ok(mut salida) = lienzo(m) else { return Vec::new() };
    let mut medio: Vec<[u16; 4]> = Vec::new();
    if medio.try_reserve_exact(nw * h).is_err() {
        return Vec::new();
    }
    // Primero a lo ancho, con el color ya por su alfa.
    for fila in pixeles.chunks_exact(w).take(h) {
        for x in 0..nw {
            let mut suma = [0u64; 4];
            let total = pesos(x as u64, w as u64, nw as u64, |s, p| {
                let c = fila[s];
                let a = u64::from(c >> 24);
                suma[0] += a * 255 * p;
                for (k, d) in [(1, 16), (2, 8), (3, 0)] {
                    suma[k] += u64::from(c >> d & 255) * a * p;
                }
            });
            medio.push(suma.map(|v| ((v + total / 2) / total) as u16));
        }
    }
    let mut suma = alloc::vec![[0u64; 4]; nw];
    for (y, fila) in salida.chunks_exact_mut(nw).enumerate().take(nh) {
        suma.fill([0; 4]);
        let total = pesos(y as u64, h as u64, nh as u64, |s, p| {
            for (suma, m) in suma.iter_mut().zip(&medio[s * nw..(s + 1) * nw]) {
                for (s, &v) in suma.iter_mut().zip(m) {
                    *s += u64::from(v) * p;
                }
            }
        });
        for (p, s) in fila.iter_mut().zip(&suma) {
            let [a, r, g, b] = s.map(|v| (v + total / 2) / total);
            if a > 0 {
                let c = |v: u64| ((v * 255 + a / 2) / a).min(255) as u32;
                *p = (((a + 127) / 255) as u32) << 24 | c(r) << 16 | c(g) << 8 | c(b);
            }
        }
    }
    salida
}
