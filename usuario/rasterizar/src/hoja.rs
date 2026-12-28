//! Cómo se pone una página o una imagen en el papel: girada si el papel está en la
//! otra orientación, centrada y sin salirse.

use crate::camino::Matriz;
use crate::imagen::{Imagen, pixeles, reservar};
use crate::jpeg::Jpeg;
use crate::lienzo::{Lienzo, Mezcla};

/// El papel en píxeles y sus puntos por pulgada.
#[derive(Clone, Copy, Debug)]
pub struct Papel {
    pub ancho: usize,
    pub alto: usize,
    pub ppp_x: f64,
    pub ppp_y: f64,
}

/// El margen que las impresoras no alcanzan, en puntos (unos 4 mm).
pub const MARGEN: f64 = 12.0;

/// La matriz que lleva una página de `ancho`×`alto` puntos (origen abajo a la
/// izquierda) al papel. `ampliar`: si lo pequeño crece hasta llenarlo.
pub fn encajar(ancho: f64, alto: f64, papel: Papel, margen: f64, ampliar: bool) -> Matriz {
    let (ancho, alto) = (ancho.max(1.0), alto.max(1.0));
    let (pw, ph) = (papel.ancho as f64 * 72.0 / papel.ppp_x, papel.alto as f64 * 72.0 / papel.ppp_y);
    // Girar un cuarto en sentido contrario a las agujas si conviene.
    let girar = (ancho > alto) != (pw > ph) && (ancho - alto).max(alto - ancho) > 1.0;
    let (giro, w, h) = if girar {
        (Matriz::nueva(0.0, 1.0, -1.0, 0.0, alto, 0.0), alto, ancho)
    } else {
        (Matriz::IDENTIDAD, ancho, alto)
    };
    let (lw, lh) = ((pw - 2.0 * margen).max(1.0), (ph - 2.0 * margen).max(1.0));
    let mut s = (lw / w).min(lh / h);
    // Una página del tamaño del papel (o por poco) va a su tamaño.
    if !ampliar && s > 0.99 {
        s = 1.0;
    }
    let centrado = Matriz::nueva(s, 0.0, 0.0, s, (pw - s * w) / 2.0, (ph - s * h) / 2.0);
    let a_pixeles = Matriz::nueva(papel.ppp_x / 72.0, 0.0, 0.0, -papel.ppp_y / 72.0, 0.0, papel.alto as f64);
    giro.luego(&centrado).luego(&a_pixeles)
}

/// Pone una imagen suelta (una foto, un escaneo) llenando el papel.
pub fn poner_imagen(lienzo: &mut Lienzo, img: &Imagen, papel: Papel) {
    let (w, h) = (f64::from(img.ancho), f64::from(img.alto));
    let pagina = encajar(w, h, papel, MARGEN, true);
    // Los píxeles de la imagen van con la y hacia abajo.
    let m = Matriz::nueva(1.0, 0.0, 0.0, -1.0, 0.0, h).luego(&pagina);
    let todo = lienzo.todo();
    lienzo.imagen(img, m, 255, Mezcla::Normal, &todo);
}

/// Un JPEG como imagen que se puede poner. Las de cuatro tintas de Adobe vienen
/// invertidas.
pub fn de_jpeg(j: Jpeg) -> Result<Imagen, alloc::string::String> {
    match j.componentes {
        1 | 3 => Ok(Imagen { ancho: j.ancho, alto: j.alto, canales: j.componentes, datos: j.datos, alfa: None }),
        4 => {
            let n = pixeles(j.ancho, j.alto)?;
            let mut datos = reservar(n * 3)?;
            for (d, p) in datos.chunks_exact_mut(3).zip(j.datos.chunks_exact(4)) {
                let v = |i: usize| u32::from(if j.adobe { 255 - p[i] } else { p[i] });
                for (c, d) in d.iter_mut().enumerate() {
                    *d = (255 - (v(c) + v(3)).min(255)) as u8;
                }
            }
            Ok(Imagen { ancho: j.ancho, alto: j.alto, canales: 3, datos, alfa: None })
        }
        _ => Err(alloc::string::String::from("un JPEG con un número raro de componentes")),
    }
}
