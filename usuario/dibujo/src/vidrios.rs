//! Variantes del desenfoque: lo ya difuminado se ve además como acrílico,
//! vidrio, agua, gotas… Todo sale de la posición, del tiempo y de los toques,
//! sin guardar nada de un cuadro a otro.

use alloc::vec::Vec;

use crate::cuadrilla::por_tiras;
use crate::efectos::{Imagen, color_entre};
use crate::entero::seno;
use crate::imagenes::muestra;

/// Los tantos por ciento, de 0 a 100; las velocidades, en centésimas (100 = 1,
/// 0 = quieta); las distancias, en píxeles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Variante {
    #[default]
    Ninguna,
    /// Un cristal con el borde curvo que desvía la luz.
    Acrilico { refraccion: i32, borde: i32, claridad: u32, aberracion: u32, tinte: u32 },
    Aurora { color_1: u32, color_2: u32, intensidad: u32, velocidad: u32 },
    Gotas { velocidad: u32 },
    /// Un líquido que llena la ventana hasta cierto nivel.
    Frasco { color: u32, distorsion: i32, lleno: u32, turbulencia: u32, velocidad: u32 },
    Vidrio { refraccion: i32, relieve: u32, tamano: i32 },
    Bruma { intensidad: u32, irisado: u32 },
    Calor { velocidad: u32 },
    /// Un aro que sale de cada clic.
    Onda { ms: u32, radio: i32, fuerza: i32, ancho: i32 },
    /// Aros que deja el puntero al pasar.
    Agua { ms: u32, radio: i32, fuerza: i32, velocidad: u32, amortiguacion: u32 },
}

/// Un clic o un paso del puntero: dónde, desde la esquina de la zona, y hace
/// cuántos milisegundos.
#[derive(Clone, Copy, Debug, Default)]
pub struct Toque {
    pub x: i32,
    pub y: i32,
    pub hace: u32,
}

/// Un número fijo por celda.
fn azar(x: i32, y: i32) -> u32 {
    let h = ((x as u32).wrapping_mul(0x9e37_79b1) ^ (y as u32).wrapping_mul(0x85eb_ca77)).wrapping_mul(0xc2b2_ae3d);
    h ^ h >> 15
}

/// `color` sobre `p`, con su alfa por `parte` (0 a 256).
fn tenir(p: u32, color: u32, parte: i32) -> u32 {
    let t = (color >> 24) as i32 * parte.clamp(0, 256) / 255;
    color_entre(p, color | 0xff00_0000, t as u32) | 0xff00_0000
}

/// En qué va lo que se mueve: una vuelta cada segundo con velocidad 100.
fn fase(ms: u64, velocidad: u32) -> i32 {
    (ms % 1_000_000 * u64::from(velocidad) * 65536 / 100_000) as i32
}

/// Lo de cada columna de la aurora, igual en todos sus renglones: a qué altura brilla
/// cada cortina y cuánto.
struct Columna {
    bordes: [i32; 2],
    rayo: i32,
}

/// Las de una zona de `ancho` puntos reducidos `f` veces, en el momento `t`.
fn cortinas(ancho: i32, f: i32, t: i32) -> Vec<Columna> {
    let w = (ancho * f).max(1);
    let columna = |col: i32| {
        let u = (col * f + f / 2) * 65536 / w;
        let borde = |de: i32| 32768 + (seno(u + t + de) >> 3) + (seno(u * 3 - t * 2 + de) >> 4);
        Columna { bordes: [borde(0), borde(21_845)], rayo: 200 + (seno(u * 9 + t * 3) * 56 >> 16) }
    };
    (0..ancho).map(columna).collect()
}

impl Variante {
    /// Si cambia sola con el tiempo.
    pub fn viva(&self) -> bool {
        match *self {
            Variante::Aurora { velocidad, .. }
            | Variante::Gotas { velocidad }
            | Variante::Frasco { velocidad, .. }
            | Variante::Calor { velocidad } => velocidad != 0,
            _ => false,
        }
    }

    /// Si se mueve tan despacio que de un cuadro del monitor al siguiente no se nota.
    pub fn lenta(&self) -> bool {
        matches!(*self, Variante::Aurora { velocidad, .. } if velocidad <= 200)
    }

    /// Cuánto dura un toque, si los atiende.
    pub fn dura(&self) -> u32 {
        match *self {
            Variante::Onda { ms, .. } | Variante::Agua { ms, .. } => ms,
            _ => 0,
        }
    }

    /// Si atiende el paso del puntero, además de los clics.
    pub fn sigue_al_puntero(&self) -> bool {
        matches!(self, Variante::Agua { .. })
    }

    /// Si se ve igual hecha sobre lo reducido: todo en ella es suave.
    pub fn suave(&self) -> bool {
        matches!(
            self,
            Variante::Ninguna
                | Variante::Aurora { .. }
                | Variante::Bruma { .. }
                | Variante::Calor { .. }
                | Variante::Onda { .. }
                | Variante::Agua { .. }
        )
    }

    /// Pinta en `salida`, que mide lo que `difusa`, reducida `reduccion` veces.
    /// `nitida` es lo mismo sin desenfocar; `ms`, el tiempo; los toques, en
    /// puntos sin reducir.
    pub fn aplicar(
        &self,
        difusa: &Imagen<'_>,
        nitida: &Imagen<'_>,
        reduccion: usize,
        salida: &mut [u32],
        ms: u64,
        toques: &[Toque],
    ) {
        let (w, h) = (difusa.ancho, difusa.alto);
        if w <= 0 || h <= 0 || nitida.ancho < w || nitida.alto < h || salida.len() < w as usize * h as usize {
            return;
        }
        let ancho = w as usize;
        if let Variante::Aurora { color_1, color_2, intensidad, velocidad } = *self {
            let f = reduccion.max(1) as i32;
            let columnas = cortinas(w, f, fase(ms, velocidad) / 8);
            let fuerza = intensidad.min(100) as i32;
            por_tiras(&mut salida[..ancho * h as usize], ancho * 12, |tira, filas| {
                for (k, fila) in filas.chunks_exact_mut(ancho).enumerate() {
                    let cy = (tira * 12 + k) as i32;
                    let v = (cy * f + f / 2) * 65536 / (h * f).max(1);
                    // Brilla en su borde y se apaga hacia arriba y hacia abajo.
                    let brillo = |borde: i32, rayo: i32| (256 - ((v - borde).abs() >> 7)).max(0) * fuerza / 100 * rayo / 256;
                    for ((p, o), c) in fila.iter_mut().zip(difusa.renglon(cy)).zip(&columnas) {
                        let (uno, dos) = (brillo(c.bordes[0], c.rayo), brillo(c.bordes[1], c.rayo));
                        *p = if uno | dos == 0 { *o | 0xff00_0000 } else { tenir(tenir(*o, color_1, uno), color_2, dos) };
                    }
                }
            });
            return;
        }
        por_tiras(&mut salida[..ancho * h as usize], ancho * 12, |tira, filas| {
            for (k, fila) in filas.chunks_exact_mut(ancho).enumerate() {
                self.renglon(difusa, nitida, reduccion.max(1) as i32, (tira * 12 + k) as i32, fila, ms, toques);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn renglon(&self, difusa: &Imagen<'_>, nitida: &Imagen<'_>, f: i32, cy: i32, fila: &mut [u32], ms: u64, toques: &[Toque]) {
        // Las medidas de la zona sin reducir.
        let (w, h) = (difusa.ancho * f, difusa.alto * f);
        let fase = |velocidad: u32| fase(ms, velocidad);
        // Reducida, `x` e `y` ya son el centro del punto.
        let centro = if f == 1 { 32768 } else { 0 };
        let en = |x: i32, y: i32, dx: i32, dy: i32| {
            // Corrido en Q8.
            let situar = |v: i32, d: i32| ((i64::from(v) << 16) + centro + (i64::from(d) << 8)) / i64::from(f);
            muestra(difusa, situar(x, dx), situar(y, dy))
        };
        let y = cy * f + f / 2;
        let llana = difusa.renglon(cy);
        let nitida = nitida.renglon(cy);
        for (col, p) in fila.iter_mut().enumerate() {
            let x = col as i32 * f + f / 2;
            *p = match *self {
                Variante::Ninguna => llana[col],
                Variante::Acrilico { refraccion, borde, claridad, aberracion, tinte } => {
                    let lados = [x, y, w - 1 - x, h - 1 - y];
                    let d = lados.into_iter().min().unwrap_or(0);
                    let borde = borde.max(1);
                    let k = if d < borde { (borde - d) * 256 / borde } else { 0 };
                    // Cada vez más hacia la orilla, y hacia dentro.
                    let fuerza = (k * k >> 8) * refraccion;
                    let (nx, ny) = match lados.into_iter().position(|l| l == d) {
                        Some(0) => (1, 0),
                        Some(1) => (0, 1),
                        Some(2) => (-1, 0),
                        _ => (0, -1),
                    };
                    let mut c = en(x, y, nx * fuerza, ny * fuerza);
                    if aberracion != 0 && fuerza != 0 {
                        let a = fuerza * aberracion as i32 / 100;
                        let rojo = en(x, y, nx * (fuerza + a), ny * (fuerza + a));
                        let azul = en(x, y, nx * (fuerza - a), ny * (fuerza - a));
                        c = c & 0xff00_ff00 | rojo & 0x00ff_0000 | azul & 0x0000_00ff;
                    }
                    if claridad != 0 {
                        c = color_entre(c, nitida[col], claridad.min(100) * 256 / 100);
                    }
                    tenir(c, tinte, 256) | 0xff00_0000
                }
                // Se pinta entera en `aplicar`.
                Variante::Aurora { .. } => llana[col],
                Variante::Gotas { velocidad } => {
                    const CELDA: i32 = 56;
                    let baja = (ms % 10_000_000 * u64::from(velocidad) / 10_000) as i32;
                    let columna = x.div_euclid(CELDA);
                    // Cada columna cae a su paso.
                    let paso = 1 + (azar(columna, 7) & 3) as i32;
                    let v = y - baja * paso / 4 + (azar(columna, 3) & 63) as i32;
                    let renglon = v.div_euclid(CELDA);
                    let a = azar(columna, renglon);
                    let r = 5 + (a & 15) as i32;
                    let cx = r + (a >> 8 & 63) as i32 % (CELDA - 2 * r).max(1);
                    let cy = r + (a >> 16 & 63) as i32 % (CELDA - 2 * r).max(1);
                    let (dx, dy) = (x.rem_euclid(CELDA) - cx, v.rem_euclid(CELDA) - cy);
                    let d = dx * dx + dy * dy;
                    if a >> 24 > 150 || d >= r * r {
                        llana[col]
                    } else {
                        // Una lente que da vuelta a lo de detrás, con su brillo.
                        let c = en(x, y, -dx * 768, -dy * 768);
                        let luz = (d * 96 / (r * r) - (dx + dy) * 48 / r).clamp(0, 96);
                        tenir(c, 0xffff_ffff, luz)
                    }
                }
                Variante::Frasco { color, distorsion, lleno, turbulencia, velocidad } => {
                    let t = fase(velocidad) / 4;
                    let u = x * 256;
                    let onda = (seno(u + t) + seno(u * 2 - t * 3) / 2) / 4096 * turbulencia.min(500) as i32 / 100;
                    let nivel = h - h * lleno.min(100) as i32 / 100 + onda;
                    if y < nivel {
                        llana[col]
                    } else {
                        let dx = seno(y * 700 + t * 2) * distorsion / 256;
                        let dy = seno(x * 500 - t) * distorsion / 256;
                        let c = en(x, y, dx, dy);
                        // La orilla del líquido se ve más clara.
                        let c = if y - nivel < 3 { tenir(c, 0xffff_ffff, 64) } else { c };
                        tenir(c, color, 256)
                    }
                }
                Variante::Vidrio { refraccion, relieve, tamano } => {
                    let k = 65536 / tamano.max(2);
                    let fuerza = refraccion * relieve.min(1000) as i32 / 100;
                    let dx = (seno(x * k + seno(y * k / 2) / 4) * fuerza) >> 8;
                    let dy = (seno(y * k + seno(x * k / 2) / 4) * fuerza) >> 8;
                    let luz = (dx + dy) >> 6;
                    let c = en(x, y, dx, dy);
                    if luz > 0 { tenir(c, 0xffff_ffff, luz.min(28)) } else { c }
                }
                Variante::Bruma { intensidad, irisado } => {
                    let a = x * 40 + y * 64 + seno(x * 90 + y * 30) / 4;
                    let canal = |de: i32| (192 + ((seno(a + de) * irisado.min(100) as i32 / 100) >> 10)).clamp(0, 255) as u32;
                    let nacar = 0xff00_0000 | canal(0) << 16 | canal(21_845) << 8 | canal(43_690);
                    tenir(llana[col], nacar, intensidad.min(100) as i32 * 256 / 100)
                }
                Variante::Calor { velocidad } => {
                    let t = fase(velocidad);
                    let dx = (seno(y * 1800 + t) + seno(y * 700 - t / 2)) >> 7;
                    let dy = seno(x * 900 + y * 400 + t) >> 8;
                    en(x, y, dx, dy)
                }
                Variante::Onda { ms: dura, radio, fuerza, ancho } => {
                    let (dx, dy) = aros(x, y, toques, |hace| {
                        let van = (i64::from(hace) * 256 / i64::from(dura.max(1))) as i32;
                        (radio * van / 256, ancho.max(1), fuerza * (256 - van).max(0) / 256)
                    });
                    en(x, y, dx, dy)
                }
                Variante::Agua { ms: dura, radio, fuerza, velocidad, amortiguacion } => {
                    let (dx, dy) = aros(x, y, toques, |hace| {
                        let van = (i64::from(hace) * 256 / i64::from(dura.max(1))) as i32;
                        // Con más amortiguación se apaga antes.
                        let queda = (256 - van).max(0);
                        let queda = queda * (256 - van * amortiguacion.min(100) as i32 / 100).max(0) / 256;
                        let lejos = (i64::from(hace) * i64::from(velocidad) / 1000) as i32;
                        (lejos, radio.max(1), fuerza * queda / 256)
                    });
                    en(x, y, dx, dy)
                }
            };
        }
    }
}

/// Lo que corren en `(x, y)` los aros de los toques, en Q8. `aro` da, según hace
/// cuánto fue, hasta dónde llegó, su ancho y su fuerza en píxeles.
fn aros(x: i32, y: i32, toques: &[Toque], aro: impl Fn(u32) -> (i32, i32, i32)) -> (i32, i32) {
    let (mut sx, mut sy) = (0, 0);
    for t in toques {
        let (frente, ancho, fuerza) = aro(t.hace);
        let (dx, dy) = (x - t.x, y - t.y);
        if fuerza == 0 || dx.abs() > frente + ancho || dy.abs() > frente + ancho {
            continue;
        }
        let d = ((dx * dx + dy * dy) as u32).isqrt() as i32;
        let lejos = d - frente;
        if d == 0 || lejos.abs() >= ancho {
            continue;
        }
        let k = seno(lejos * 32768 / ancho) >> 8;
        sx += k * fuerza * dx / d;
        sy += k * fuerza * dy / d;
    }
    (sx.clamp(-1 << 16, 1 << 16), sy.clamp(-1 << 16, 1 << 16))
}
