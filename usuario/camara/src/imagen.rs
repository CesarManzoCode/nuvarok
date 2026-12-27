//! De lo que entrega una cámara a lo que pide cada programa: se lee a tres
//! planos YCbCr, se reduce si hace falta y se vuelve a armar en el formato
//! pedido. Nunca se amplía.

use alloc::vec::Vec;

use controlador::familias::camara::{Empaquetado, Formato};

use crate::mjpeg;

/// Una imagen en planos. El color puede ir a la mitad en cada sentido.
#[derive(Default)]
pub struct Planos {
    pub ancho: usize,
    pub alto: usize,
    pub y: Vec<u8>,
    pub cb: Vec<u8>,
    pub cr: Vec<u8>,
    /// Tamaño de los planos de color.
    pub color_ancho: usize,
    pub color_alto: usize,
    /// Los valores usan todo el byte (JFIF); si no, 16..235 (BT.601 de video).
    pub completo: bool,
}

/// Lados máximos de una imagen: el doble de una 8K, para acotar lo que se
/// reserva por lo que diga un aparato.
pub const MAX_LADO: usize = 16384;
const MAX_PIXELES: usize = 80 * 1024 * 1024;

impl Planos {
    /// Deja los planos del tamaño pedido. `false` si es imposible.
    pub fn preparar(&mut self, ancho: usize, alto: usize, color_ancho: usize, color_alto: usize) -> bool {
        if ancho == 0 || alto == 0 || ancho > MAX_LADO || alto > MAX_LADO || ancho.saturating_mul(alto) > MAX_PIXELES {
            return false;
        }
        let (n, c) = (ancho * alto, color_ancho.min(ancho) * color_alto.min(alto));
        if self.y.try_reserve(n.saturating_sub(self.y.len())).is_err()
            || self.cb.try_reserve(c.saturating_sub(self.cb.len())).is_err()
            || self.cr.try_reserve(c.saturating_sub(self.cr.len())).is_err()
        {
            return false;
        }
        self.ancho = ancho;
        self.alto = alto;
        self.color_ancho = color_ancho.min(ancho);
        self.color_alto = color_alto.min(alto);
        self.y.resize(n, 0);
        self.cb.resize(c, 128);
        self.cr.resize(c, 128);
        true
    }

    /// Para un sensor montado al revés: invertir las muestras de cada plano es
    /// girar la imagen 180°.
    pub fn girar_media_vuelta(&mut self) {
        self.y.reverse();
        self.cb.reverse();
        self.cr.reverse();
    }

    #[inline]
    fn color(&self, x: usize, fila: usize) -> (u8, u8) {
        if self.color_ancho == 0 {
            return (128, 128);
        }
        let cx = x * self.color_ancho / self.ancho;
        let cy = fila * self.color_alto / self.alto;
        let i = cy * self.color_ancho + cx;
        (self.cb.get(i).copied().unwrap_or(128), self.cr.get(i).copied().unwrap_or(128))
    }
}

/// Si `convertir` sabe leer ese formato.
pub fn se_lee(f: Formato) -> bool {
    matches!(
        f,
        Formato::Yuy2
            | Formato::Uyvy
            | Formato::Nv12
            | Formato::Nv21
            | Formato::I420
            | Formato::Yv12
            | Formato::Rgb24
            | Formato::Bgr24
            | Formato::Bgrx32
            | Formato::Gris8
            | Formato::Gris16 { .. }
            | Formato::Mjpeg
    )
}

/// Si sabe escribirlo.
pub fn se_escribe(f: Formato) -> bool {
    se_lee(f) && !matches!(f, Formato::Mjpeg | Formato::Gris16 { .. })
}

/// Los formatos a los que se ofrece convertir.
pub const SALIDAS: [Formato; 6] = [Formato::Yuy2, Formato::Nv12, Formato::I420, Formato::Bgrx32, Formato::Rgb24, Formato::Gris8];

#[inline]
fn recortar(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// BT.601 de video.
#[inline]
pub fn rgb_a_ycbcr(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
    (
        recortar(((66 * r + 129 * g + 25 * b + 128) >> 8) + 16),
        recortar(((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128),
        recortar(((112 * r - 94 * g - 18 * b + 128) >> 8) + 128),
    )
}

#[inline]
fn ycbcr_a_rgb(y: u8, cb: u8, cr: u8, completo: bool) -> (u8, u8, u8) {
    let (d, e) = (i32::from(cb) - 128, i32::from(cr) - 128);
    if completo {
        let c = i32::from(y) * 256 + 128;
        (recortar((c + 359 * e) >> 8), recortar((c - 88 * d - 183 * e) >> 8), recortar((c + 454 * d) >> 8))
    } else {
        let c = 298 * (i32::from(y) - 16) + 128;
        (recortar((c + 409 * e) >> 8), recortar((c - 100 * d - 208 * e) >> 8), recortar((c + 516 * d) >> 8))
    }
}

/// Lee un cuadro. `linea` son los bytes por línea del primer plano (0 = sin
/// relleno). El error dice qué no cuadra.
pub fn leer(formato: Formato, datos: &[u8], ancho: u32, alto: u32, linea: u32, a: &mut Planos) -> Result<(), &'static str> {
    if formato == Formato::Mjpeg {
        return mjpeg::decodificar(datos, a);
    }
    let (w, h) = (ancho as usize, alto as usize);
    let natural = formato.linea(ancho).ok_or("el formato no se puede leer")?;
    let paso = (linea as usize).max(natural);
    let largo = formato.largo(ancho, alto, linea).ok_or("el cuadro es demasiado grande")?;
    // La última línea puede venir sin su relleno.
    if datos.len() < largo.saturating_sub(paso - natural) {
        return Err("el cuadro llegó incompleto");
    }
    let (cw, ch) = match formato {
        Formato::Yuy2 | Formato::Uyvy => (w.div_ceil(2), h),
        Formato::Nv12 | Formato::Nv21 | Formato::I420 | Formato::Yv12 => (w.div_ceil(2), h.div_ceil(2)),
        Formato::Gris8 | Formato::Gris16 { .. } => (0, 0),
        _ => (w, h),
    };
    if !a.preparar(w, h, cw, ch) {
        return Err("no hay memoria para la imagen");
    }
    a.completo = matches!(formato, Formato::Gris8 | Formato::Gris16 { .. });
    let (cw, ch) = (a.color_ancho, a.color_alto);
    let fila = |n: usize| {
        let desde = n.saturating_mul(paso);
        datos.get(desde..desde.saturating_add(natural).min(datos.len())).unwrap_or(&[])
    };
    match formato {
        Formato::Yuy2 | Formato::Uyvy => {
            let (iy, ic) = if formato == Formato::Yuy2 { (0, 1) } else { (1, 0) };
            for f in 0..h {
                let s = fila(f);
                for (x, d) in a.y[f * w..(f + 1) * w].iter_mut().enumerate() {
                    *d = s.get(x * 2 + iy).copied().unwrap_or(16);
                }
                for x in 0..cw {
                    a.cb[f * cw + x] = s.get(x * 4 + ic).copied().unwrap_or(128);
                    a.cr[f * cw + x] = s.get(x * 4 + ic + 2).copied().unwrap_or(128);
                }
            }
        }
        Formato::Nv12 | Formato::Nv21 => {
            for f in 0..h {
                copiar(&mut a.y[f * w..(f + 1) * w], fila(f));
            }
            let (ib, ir) = if formato == Formato::Nv12 { (0, 1) } else { (1, 0) };
            let base = paso.saturating_mul(h);
            for f in 0..ch {
                let desde = base.saturating_add(f.saturating_mul(paso));
                for x in 0..cw {
                    a.cb[f * cw + x] = datos.get(desde.saturating_add(x * 2 + ib)).copied().unwrap_or(128);
                    a.cr[f * cw + x] = datos.get(desde.saturating_add(x * 2 + ir)).copied().unwrap_or(128);
                }
            }
        }
        Formato::I420 | Formato::Yv12 => {
            for f in 0..h {
                copiar(&mut a.y[f * w..(f + 1) * w], fila(f));
            }
            let paso_color = paso.div_ceil(2);
            let primero = paso.saturating_mul(h);
            let segundo = primero.saturating_add(paso_color.saturating_mul(ch));
            let (base_b, base_r) = if formato == Formato::I420 { (primero, segundo) } else { (segundo, primero) };
            for f in 0..ch {
                let salto = f.saturating_mul(paso_color);
                copiar(&mut a.cb[f * cw..(f + 1) * cw], datos.get(base_b.saturating_add(salto)..).unwrap_or(&[]));
                copiar(&mut a.cr[f * cw..(f + 1) * cw], datos.get(base_r.saturating_add(salto)..).unwrap_or(&[]));
            }
        }
        Formato::Rgb24 | Formato::Bgr24 | Formato::Bgrx32 => {
            let n = if formato == Formato::Bgrx32 { 4 } else { 3 };
            for f in 0..h {
                let s = fila(f);
                for x in 0..w {
                    let p = s.get(x * n..x * n + 3).unwrap_or(&[0, 0, 0]);
                    let (r, g, b) = if formato == Formato::Rgb24 { (p[0], p[1], p[2]) } else { (p[2], p[1], p[0]) };
                    let (y, cb, cr) = rgb_a_ycbcr(r, g, b);
                    let i = f * w + x;
                    a.y[i] = y;
                    a.cb[i] = cb;
                    a.cr[i] = cr;
                }
            }
        }
        Formato::Gris8 => {
            for f in 0..h {
                copiar(&mut a.y[f * w..(f + 1) * w], fila(f));
            }
        }
        Formato::Gris16 { bits } => {
            let corrimiento = u32::from(bits.clamp(8, 16)) - 8;
            for f in 0..h {
                let s = fila(f);
                for (x, d) in a.y[f * w..(f + 1) * w].iter_mut().enumerate() {
                    let v = u16::from_le_bytes([s.get(x * 2).copied().unwrap_or(0), s.get(x * 2 + 1).copied().unwrap_or(0)]);
                    *d = (v >> corrimiento).min(255) as u8;
                }
            }
        }
        Formato::Profundidad16
        | Formato::Mjpeg
        | Formato::H264
        | Formato::H265
        | Formato::Bayer { empaquetado: Empaquetado::Suelto | Empaquetado::Mipi | Empaquetado::Ipu3, .. }
        | Formato::Otro(_) => return Err("el formato no se convierte"),
    }
    Ok(())
}

fn copiar(destino: &mut [u8], origen: &[u8]) {
    let n = destino.len().min(origen.len());
    destino[..n].copy_from_slice(&origen[..n]);
}

/// Reduce un plano promediando los píxeles que caen en cada uno del destino.
fn reducir(origen: &[u8], ow: usize, oh: usize, destino: &mut Vec<u8>, dw: usize, dh: usize) {
    destino.clear();
    destino.reserve(dw * dh);
    if ow == 0 || oh == 0 {
        destino.resize(dw * dh, 128);
        return;
    }
    for y in 0..dh {
        let y0 = y * oh / dh;
        let y1 = (((y + 1) * oh).div_ceil(dh)).clamp(y0 + 1, oh);
        for x in 0..dw {
            let x0 = x * ow / dw;
            let x1 = (((x + 1) * ow).div_ceil(dw)).clamp(x0 + 1, ow);
            let (mut suma, mut n) = (0u32, 0u32);
            for f in y0..y1 {
                for &v in origen.get(f * ow + x0..f * ow + x1).unwrap_or(&[]) {
                    suma += u32::from(v);
                    n += 1;
                }
            }
            destino.push(((suma + n / 2) / n.max(1)) as u8);
        }
    }
}

/// La misma imagen a un tamaño menor o igual.
pub fn escalar(de: &Planos, ancho: usize, alto: usize, a: &mut Planos) -> bool {
    let (ancho, alto) = (ancho.min(de.ancho), alto.min(de.alto));
    let cw = (de.color_ancho * ancho).div_ceil(de.ancho.max(1));
    let ch = (de.color_alto * alto).div_ceil(de.alto.max(1));
    if !a.preparar(ancho, alto, cw, ch) {
        return false;
    }
    a.completo = de.completo;
    reducir(&de.y, de.ancho, de.alto, &mut a.y, ancho, alto);
    if a.color_ancho != 0 {
        reducir(&de.cb, de.color_ancho, de.color_alto, &mut a.cb, a.color_ancho, a.color_alto);
        reducir(&de.cr, de.color_ancho, de.color_alto, &mut a.cr, a.color_ancho, a.color_alto);
    }
    true
}

/// Arma `de` en `formato`, sin relleno, al final de `a` vaciado.
pub fn escribir(de: &Planos, formato: Formato, a: &mut Vec<u8>) -> Result<(), &'static str> {
    let (w, h) = (de.ancho, de.alto);
    let largo = formato.largo(w as u32, h as u32, 0).ok_or("el formato no se puede armar")?;
    a.clear();
    a.try_reserve(largo).map_err(|_| "no hay memoria para la imagen")?;
    a.resize(largo, 0);
    // A video se le baja el rango de JFIF.
    let video = !matches!(formato, Formato::Gris8 | Formato::Rgb24 | Formato::Bgr24 | Formato::Bgrx32);
    let luz = |v: u8| if video && de.completo { 16 + ((u32::from(v) * 219 + 127) / 255) as u8 } else { v };
    let tono = |v: u8| {
        if video && de.completo { recortar(128 + (i32::from(v) - 128) * 224 / 255) } else { v }
    };
    let n = w * h;
    match formato {
        Formato::Yuy2 | Formato::Uyvy => {
            let (iy, ic) = if formato == Formato::Yuy2 { (0, 1) } else { (1, 0) };
            let paso = w * 2;
            for f in 0..h {
                let s = &mut a[f * paso..(f + 1) * paso];
                for x in 0..w {
                    s[x * 2 + iy] = luz(de.y[f * w + x]);
                    let (cb, cr) = de.color(x & !1, f);
                    s[x * 2 + ic] = tono(if x % 2 == 0 { cb } else { cr });
                }
            }
        }
        Formato::Nv12 | Formato::Nv21 | Formato::I420 | Formato::Yv12 => {
            for (d, &v) in a[..n].iter_mut().zip(&de.y) {
                *d = luz(v);
            }
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            for f in 0..ch {
                for x in 0..cw {
                    let (cb, cr) = de.color((x * 2).min(w - 1), (f * 2).min(h - 1));
                    let (cb, cr) = (tono(cb), tono(cr));
                    let i = f * cw + x;
                    match formato {
                        // El color intercalado va en líneas del ancho de las de brillo.
                        Formato::Nv12 | Formato::Nv21 => {
                            let d = n + f * w + x * 2;
                            let (p, s) = if formato == Formato::Nv12 { (cb, cr) } else { (cr, cb) };
                            if let Some(v) = a.get_mut(d) {
                                *v = p;
                            }
                            if let Some(v) = a.get_mut(d + 1) {
                                *v = s;
                            }
                        }
                        _ => {
                            let (p, s) = if formato == Formato::I420 { (cb, cr) } else { (cr, cb) };
                            if let Some(v) = a.get_mut(n + i) {
                                *v = p;
                            }
                            if let Some(v) = a.get_mut(n + cw * ch + i) {
                                *v = s;
                            }
                        }
                    }
                }
            }
        }
        Formato::Rgb24 | Formato::Bgr24 | Formato::Bgrx32 => {
            let k = if formato == Formato::Bgrx32 { 4 } else { 3 };
            for f in 0..h {
                for x in 0..w {
                    let (cb, cr) = de.color(x, f);
                    let (r, g, b) = ycbcr_a_rgb(de.y[f * w + x], cb, cr, de.completo);
                    let d = (f * w + x) * k;
                    let p = &mut a[d..d + 3];
                    if formato == Formato::Rgb24 {
                        p.copy_from_slice(&[r, g, b]);
                    } else {
                        p.copy_from_slice(&[b, g, r]);
                    }
                }
            }
        }
        Formato::Gris8 => {
            for (d, &v) in a.iter_mut().zip(&de.y) {
                *d = if de.completo { v } else { recortar((i32::from(v) - 16) * 255 / 219) };
            }
        }
        _ => return Err("el formato no se puede armar"),
    }
    Ok(())
}
