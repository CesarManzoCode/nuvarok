//! Lectores de deslizamiento: la imagen se arma con las tiras (o líneas) que
//! pasan mientras el dedo se mueve, buscando cuánto avanzó entre una y otra.

use alloc::vec::Vec;

use crate::imagen::{Imagen, LADO_MAXIMO};

/// Diferencia media entre `a` corrida `corrida` columnas y filas, y `b`.
fn distancia(a: &[u8], b: &[u8], ancho: usize, alto: usize, dy: usize, dx: isize) -> u32 {
    let (mut suma, mut n) = (0u64, 0u64);
    for y in dy..alto {
        for x in 0..ancho {
            let Some(xa) = x.checked_add_signed(dx).filter(|v| *v < ancho) else { continue };
            suma += u64::from(a[y * ancho + xa].abs_diff(b[(y - dy) * ancho + x]));
            n += 1;
        }
    }
    if n == 0 { u32::MAX } else { (suma * 256 / n) as u32 }
}

/// Junta tiras de `ancho`×`alto` tomadas mientras el dedo se desliza. Prueba los
/// dos sentidos y se queda con el que mejor encaja.
pub fn armar_tiras(tiras: &[Vec<u8>], ancho: usize, alto: usize) -> Imagen {
    armar_tiras_medido(tiras, ancho, alto).0
}

/// Como `armar_tiras`, y además cuánto desencajan en promedio las tiras ya
/// juntas: sirve para elegir entre dos maneras de leerlas.
pub fn armar_tiras_medido(tiras: &[Vec<u8>], ancho: usize, alto: usize) -> (Imagen, u64) {
    let validas: Vec<&[u8]> = tiras.iter().map(Vec::as_slice).filter(|t| t.len() >= ancho * alto).collect();
    if validas.len() < 2 || ancho == 0 || alto < 4 {
        return (Imagen::nueva(ancho, alto, validas.first().map(|t| t.to_vec()).unwrap_or_default()), u64::MAX);
    }
    // Para cada par, el avance y el costo, en cada sentido.
    let mut sentidos = [(0u64, Vec::new()), (0u64, Vec::new())];
    for par in validas.windows(2) {
        for (s, sentido) in sentidos.iter_mut().enumerate() {
            let (antes, despues) = if s == 0 { (par[0], par[1]) } else { (par[1], par[0]) };
            let mut mejor = (u32::MAX, 0usize, 0isize);
            for dy in 0..alto - 2 {
                for dx in -4isize..=4 {
                    let d = distancia(antes, despues, ancho, alto, dy, dx);
                    if d < mejor.0 {
                        mejor = (d, dy, dx);
                    }
                }
            }
            sentido.0 += u64::from(mejor.0);
            sentido.1.push((mejor.1, mejor.2));
        }
    }
    let [adelante, atras] = sentidos;
    let costo = adelante.0.min(atras.0) / (validas.len() as u64 - 1);
    let (pasos, orden): (_, Vec<&[u8]>) = if adelante.0 <= atras.0 {
        (adelante.1, validas)
    } else {
        let mut o = validas;
        o.reverse();
        let mut p = atras.1;
        p.reverse();
        (p, o)
    };
    // Cada tira se escribe corrida lo que lleva acumulado.
    let total: usize = alto + pasos.iter().map(|p| p.0).sum::<usize>();
    let total = total.min(LADO_MAXIMO);
    let mut pixeles = Vec::new();
    pixeles.resize(ancho * total, 255u8);
    let (mut y0, mut x0) = (0usize, 0isize);
    for (i, t) in orden.iter().enumerate() {
        if i > 0 {
            y0 += pasos[i - 1].0;
            x0 = (x0 + pasos[i - 1].1).clamp(-(ancho as isize) / 4, ancho as isize / 4);
        }
        for y in 0..alto {
            for x in 0..ancho {
                let destino = x.checked_add_signed(x0).filter(|v| *v < ancho);
                if let Some(x1) = destino
                    && y0 + y < total
                {
                    pixeles[(y0 + y) * ancho + x1] = t[y * ancho + x];
                }
            }
        }
    }
    (Imagen::nueva(ancho, total, pixeles), costo)
}

/// Junta líneas sueltas: se guarda una solo cuando difiere lo bastante de la
/// última guardada, para que la velocidad del dedo no estire la imagen.
pub fn armar_lineas(lineas: &[&[u8]], ancho: usize) -> Imagen {
    let mut pixeles: Vec<u8> = Vec::new();
    let mut alto = 0;
    let mut ultima: Option<&[u8]> = None;
    for l in lineas {
        let Some(l) = l.get(..ancho) else { continue };
        let cambia = ultima.is_none_or(|u| u.iter().zip(l).map(|(a, b)| u32::from(a.abs_diff(*b))).sum::<u32>() > ancho as u32 * 9);
        if cambia && alto < LADO_MAXIMO {
            pixeles.extend_from_slice(l);
            alto += 1;
            ultima = Some(l);
        }
    }
    Imagen::nueva(ancho, alto, pixeles)
}
