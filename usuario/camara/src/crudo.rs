//! La imagen de un sensor crudo: desempaquetar el mosaico de Bayer, quitar el
//! nivel de negro, interpolar el color, balancear, aplicar la curva de salida y
//! medir lo que necesitan la exposición, el balance y el enfoque automáticos.
//!
//! Todo por programa, en el procesador: los motores de imagen de los portátiles
//! (ImgU de IPU3, PSYS de IPU6) no se usan.

use alloc::boxed::Box;
use alloc::vec::Vec;

use controlador::familias::camara::{Control, Empaquetado, OrdenBayer};

use crate::imagen::{Planos, rgb_a_ycbcr};

/// Pasa el mosaico a una muestra de 16 bits por píxel. `linea` en bytes (0 =
/// sin relleno).
pub fn desempaquetar(
    datos: &[u8],
    ancho: usize,
    alto: usize,
    linea: usize,
    bits: u8,
    empaquetado: Empaquetado,
    a: &mut Vec<u16>,
) -> Result<(), &'static str> {
    let natural = match empaquetado {
        Empaquetado::Suelto if bits <= 8 => ancho,
        Empaquetado::Suelto => ancho * 2,
        Empaquetado::Mipi if matches!(bits, 8 | 10 | 12) => (ancho * usize::from(bits)).div_ceil(8),
        Empaquetado::Mipi => return Err("crudo empaquetado de un ancho de bits que no se conoce"),
        Empaquetado::Ipu3 if bits == 10 => ancho.div_ceil(25) * 32,
        Empaquetado::Ipu3 => return Err("el empaquetado del IPU3 es de 10 bits"),
    };
    let paso = linea.max(natural);
    if alto == 0 || ancho == 0 || datos.len() < paso.saturating_mul(alto - 1).saturating_add(natural) {
        return Err("el cuadro crudo llegó incompleto");
    }
    let n = ancho.checked_mul(alto).ok_or("el cuadro crudo es demasiado grande")?;
    a.clear();
    a.try_reserve(n).map_err(|_| "no hay memoria para el cuadro crudo")?;
    let mascara = (1u32 << bits.clamp(1, 16)) - 1;
    for f in 0..alto {
        let s = &datos[f * paso..f * paso + natural];
        let inicio = a.len();
        match empaquetado {
            Empaquetado::Suelto if bits <= 8 => a.extend(s.iter().map(|&b| u16::from(b))),
            Empaquetado::Suelto => a.extend(s.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]]) & mascara as u16)),
            Empaquetado::Mipi if bits == 8 => a.extend(s.iter().map(|&b| u16::from(b))),
            Empaquetado::Mipi if bits == 10 => {
                // Cuatro píxeles: sus 8 bits altos y después sus 2 bajos juntos.
                for p in s.chunks(5) {
                    let bajos = p.get(4).copied().unwrap_or(0);
                    for i in 0..4usize {
                        let alto = p.get(i).copied().unwrap_or(0);
                        a.push(u16::from(alto) << 2 | u16::from((bajos >> (2 * i)) & 3));
                    }
                }
            }
            Empaquetado::Mipi => {
                for p in s.chunks(3) {
                    let bajos = p.get(2).copied().unwrap_or(0);
                    for i in 0..2usize {
                        let alto = p.get(i).copied().unwrap_or(0);
                        a.push(u16::from(alto) << 4 | u16::from((bajos >> (4 * i)) & 15));
                    }
                }
            }
            Empaquetado::Ipu3 => {
                // 25 píxeles seguidos, del bit más bajo al más alto, en 32 bytes.
                for p in s.chunks(32) {
                    let (mut acumulado, mut cuantos) = (0u32, 0u32);
                    let mut bytes = p.iter();
                    for _ in 0..25 {
                        while cuantos < 10 {
                            acumulado |= u32::from(bytes.next().copied().unwrap_or(0)) << cuantos;
                            cuantos += 8;
                        }
                        a.push((acumulado & 0x3ff) as u16);
                        acumulado >>= 10;
                        cuantos -= 10;
                    }
                }
            }
        }
        a.resize(inicio + ancho, 0);
    }
    Ok(())
}

/// Lo que se le aplica al mosaico.
pub struct Ajustes {
    /// En muestras del sensor.
    pub negro: u16,
    /// Rojo, verde y azul; 256 = ×1.
    pub ganancias: [u32; 3],
    curva: Box<[u8; 4096]>,
}

fn raiz(n: u32) -> u32 {
    if n < 2 {
        return n;
    }
    let mut x = 1u32 << ((33 - n.leading_zeros()) / 2);
    loop {
        let y = (x + n / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

impl Ajustes {
    pub fn nuevos(bits: u8) -> Ajustes {
        // La salida sigue la raíz de la luz (gamma 2), cercana a la de la norma sRGB.
        let mut curva = Box::new([0u8; 4096]);
        for (i, v) in curva.iter_mut().enumerate() {
            *v = raiz(i as u32 * 255 * 255 / 4095).min(255) as u8;
        }
        // El negro habitual de los sensores: 1/16 de la escala.
        Ajustes { negro: 1 << bits.clamp(8, 16).saturating_sub(4), ganancias: [256; 3], curva }
    }
}

/// Lo medido en un cuadro, en lineal de 0 a 4095 antes de las ganancias.
#[derive(Clone, Copy, Debug, Default)]
pub struct Medidas {
    pub rojo: u32,
    pub verde: u32,
    pub azul: u32,
    /// Suma de diferencias del verde en el centro: sube con el enfoque.
    pub nitidez: u64,
}

/// El color (0 rojo, 1 verde, 2 azul) de cada posición del cuadro de 2×2.
fn colores(orden: OrdenBayer) -> [usize; 4] {
    match orden {
        OrdenBayer::Rggb => [0, 1, 1, 2],
        OrdenBayer::Grbg => [1, 0, 2, 1],
        OrdenBayer::Gbrg => [1, 2, 0, 1],
        OrdenBayer::Bggr => [2, 1, 1, 0],
        // Sin color: no se usa.
        OrdenBayer::Mono => [1, 1, 1, 1],
    }
}

/// Revela el mosaico a planos 4:2:0. Con `mitad`, un píxel por cada cuadro de
/// 2×2 (sin interpolar).
pub fn revelar(
    m: &[u16],
    ancho: usize,
    alto: usize,
    bits: u8,
    orden: OrdenBayer,
    ajustes: &Ajustes,
    mitad: bool,
    a: &mut Planos,
) -> Result<Medidas, &'static str> {
    let (w, h) = (ancho & !1, alto & !1);
    if w < 4 || h < 4 || m.len() < ancho.saturating_mul(alto) {
        return Err("un mosaico demasiado chico");
    }
    let (sw, sh) = if mitad { (w / 2, h / 2) } else { (w, h) };
    if !a.preparar(sw, sh, sw.div_ceil(2), sh.div_ceil(2)) {
        return Err("no hay memoria para la imagen");
    }
    a.completo = false;
    let negro = i32::from(ajustes.negro);
    let tope = ((1i32 << bits.clamp(8, 16)) - 1 - negro).max(1);
    // Lineal sin negro, a 12 bits.
    let escala = |v: u16| ((i32::from(v) - negro).clamp(0, tope) as u32) * 4095 / tope as u32;
    let en = |x: usize, y: usize| escala(m[y * ancho + x]);
    let color = colores(orden);
    let mono = orden == OrdenBayer::Mono;
    let salida = |c: usize, v: u32| ajustes.curva[((v.saturating_mul(ajustes.ganancias[c])) >> 8).min(4095) as usize];

    let mut suma = [0u64; 3];
    let mut cuenta = 0u64;
    let mut nitidez = 0u64;
    let (cx0, cx1, cy0, cy1) = (w / 3, w * 2 / 3, h / 3, h * 2 / 3);
    for y in (0..h - 1).step_by(8) {
        for x in (0..w - 1).step_by(8) {
            let cuadro = [en(x, y), en(x + 1, y), en(x, y + 1), en(x + 1, y + 1)];
            let mut c = [0u32; 3];
            for (i, &v) in cuadro.iter().enumerate() {
                c[color[i]] += v;
            }
            if mono {
                let v = u64::from(cuadro.iter().sum::<u32>() / 4);
                suma = [suma[0] + v, suma[1] + v, suma[2] + v];
            } else {
                suma[0] += u64::from(c[0]);
                suma[1] += u64::from(c[1] / 2);
                suma[2] += u64::from(c[2]);
            }
            cuenta += 1;
        }
    }
    // El verde de la primera fila, cada dos columnas, para el enfoque.
    let desfase = usize::from(color[0] != 1);
    for y in (cy0 & !1..cy1).step_by(6) {
        let mut x = (cx0 & !1) + desfase;
        while x + 2 < cx1 {
            nitidez += u64::from(en(x, y).abs_diff(en(x + 2, y)));
            x += 2;
        }
    }

    // Una fila de color por cada dos de brillo.
    let mut fila_cb = alloc::vec![0u32; sw.div_ceil(2)];
    let mut fila_cr = alloc::vec![0u32; sw.div_ceil(2)];
    for y in 0..sh {
        for x in 0..sw {
            let mut c = [0u32; 3];
            if mitad {
                let cuadro = [en(2 * x, 2 * y), en(2 * x + 1, 2 * y), en(2 * x, 2 * y + 1), en(2 * x + 1, 2 * y + 1)];
                for (i, &v) in cuadro.iter().enumerate() {
                    c[color[i]] += v;
                }
                c[1] /= 2;
                if mono {
                    c = [cuadro.iter().sum::<u32>() / 4; 3];
                }
            } else if mono {
                c = [en(x, y); 3];
            } else {
                // Bilineal: el color propio y el promedio de los vecinos de los otros dos.
                let (xm, xp) = (if x == 0 { 1 } else { x - 1 }, if x + 1 >= w { x - 1 } else { x + 1 });
                let (ym, yp) = (if y == 0 { 1 } else { y - 1 }, if y + 1 >= h { y - 1 } else { y + 1 });
                let propio = color[(y & 1) * 2 + (x & 1)];
                let v = en(x, y);
                let cruz = (en(xm, y) + en(xp, y) + en(x, ym) + en(x, yp)) / 4;
                let diagonal = (en(xm, ym) + en(xp, ym) + en(xm, yp) + en(xp, yp)) / 4;
                let horizontal = (en(xm, y) + en(xp, y)) / 2;
                let vertical = (en(x, ym) + en(x, yp)) / 2;
                if propio == 1 {
                    // En un verde, uno de los otros está a los lados y el otro arriba.
                    let lado = color[(y & 1) * 2 + ((x + 1) & 1)];
                    c[1] = v;
                    c[lado] = horizontal;
                    c[2 - lado] = vertical;
                } else {
                    c[propio] = v;
                    c[1] = cruz;
                    c[2 - propio] = diagonal;
                }
            }
            let (luma, cb, cr) = rgb_a_ycbcr(salida(0, c[0]), salida(1, c[1]), salida(2, c[2]));
            a.y[y * sw + x] = luma;
            fila_cb[x / 2] += u32::from(cb);
            fila_cr[x / 2] += u32::from(cr);
        }
        if y % 2 == 1 || y + 1 == sh {
            let filas = 1 + y % 2;
            let cw = a.color_ancho;
            for x in 0..cw {
                let n = (filas * 2.min(sw - x * 2)) as u32;
                let i = (y / 2) * cw + x;
                a.cb[i] = (fila_cb[x] / n.max(1)) as u8;
                a.cr[i] = (fila_cr[x] / n.max(1)) as u8;
            }
            fila_cb.fill(0);
            fila_cr.fill(0);
        }
    }
    let media = |v: u64| (v / cuenta.max(1)) as u32;
    Ok(Medidas { rojo: media(suma[0]), verde: media(suma[1]), azul: media(suma[2]), nitidez })
}

/// Dónde está y hasta dónde llega un control del sensor.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rango {
    pub minimo: i64,
    pub maximo: i64,
    pub actual: i64,
}

#[derive(Clone, Copy)]
enum Foco {
    Barrido { proximo: i64, fin: i64, paso: i64, mejor: i64, valor: u64, fino: bool },
    Quieto { referencia: u64, distintos: u32 },
}

/// La luz que se busca: el gris medio, 18 % de la escala lineal.
const OBJETIVO: u64 = 737;
/// Cuadros que tarda un sensor en aplicar un cambio.
const RETRASO: u32 = 3;

/// Exposición, balance y enfoque automáticos de un sensor.
pub struct Automaticos {
    pub exposicion: bool,
    pub balance: bool,
    pub enfoque: bool,
    cuadros: u32,
    foco: Option<Foco>,
}

impl Automaticos {
    pub fn nuevos() -> Automaticos {
        Automaticos { exposicion: true, balance: true, enfoque: true, cuadros: 0, foco: None }
    }

    /// Vuelve a buscar el foco desde el principio.
    pub fn reenfocar(&mut self) {
        self.foco = None;
    }

    /// Con lo medido en un cuadro, ajusta las ganancias de color y devuelve lo
    /// que hay que cambiar en el sensor. `ganancia` está en 256 = ×1.
    pub fn procesar(
        &mut self,
        medidas: &Medidas,
        ajustes: &mut Ajustes,
        exposicion: Option<Rango>,
        ganancia: Option<Rango>,
        enfoque: Option<Rango>,
    ) -> Vec<(Control, i64)> {
        let mut cambios = Vec::new();
        self.cuadros = self.cuadros.wrapping_add(1);
        if self.balance && medidas.rojo > 16 && medidas.azul > 16 && medidas.verde > 16 {
            // Mundo gris: el promedio de la escena es neutro.
            let buscada = |otro: u32| ((u64::from(medidas.verde) * 256 / u64::from(otro)) as u32).clamp(160, 1024);
            let suave = |antes: u32, nueva: u32| (antes * 7 + nueva + 4) / 8;
            ajustes.ganancias[0] = suave(ajustes.ganancias[0], buscada(medidas.rojo));
            ajustes.ganancias[2] = suave(ajustes.ganancias[2], buscada(medidas.azul));
        }
        if self.exposicion && self.cuadros % RETRASO == 0 {
            let luz = (u64::from(medidas.rojo) + 2 * u64::from(medidas.verde) + u64::from(medidas.azul)) / 4;
            let exp = exposicion.unwrap_or_default();
            let gan = ganancia.unwrap_or(Rango { minimo: 256, maximo: 256, actual: 256 });
            let luz = luz.max(1);
            // Cerca del objetivo no se toca, para que no oscile.
            if exposicion.is_some() && (luz * 100 < OBJETIVO * 90 || luz * 100 > OBJETIVO * 112) {
                let total = (exp.actual.max(1) as u64).saturating_mul(gan.actual.max(1) as u64);
                let factor = (OBJETIVO * 256 / luz).clamp(128, 512);
                let buscado = total.saturating_mul(factor) / 256;
                // Primero se alarga la exposición y solo después se sube la ganancia.
                let base = gan.minimo.max(1) as u64;
                let e = (buscado / base).clamp(exp.minimo.max(1) as u64, exp.maximo.max(1) as u64);
                let g = (buscado / e.max(1)).clamp(base, gan.maximo.max(1) as u64);
                if e as i64 != exp.actual {
                    cambios.push((Control::Exposicion, e as i64));
                }
                if ganancia.is_some() && g as i64 != gan.actual {
                    cambios.push((Control::Ganancia, g as i64));
                }
            }
        }
        if self.enfoque
            && let Some(r) = enfoque
            && let Some(posicion) = self.enfocar(medidas.nitidez, r)
        {
            cambios.push((Control::Enfoque, posicion));
        }
        cambios
    }

    /// Búsqueda por contraste: un barrido grueso, otro fino alrededor del mejor
    /// y quietud hasta que la escena cambie.
    fn enfocar(&mut self, nitidez: u64, r: Rango) -> Option<i64> {
        let amplitud = r.maximo.saturating_sub(r.minimo);
        if amplitud <= 0 {
            return None;
        }
        let Some(foco) = self.foco else {
            let paso = (amplitud / 10).max(1);
            self.foco = Some(Foco::Barrido { proximo: r.minimo, fin: r.maximo, paso, mejor: r.minimo, valor: 0, fino: false });
            return Some(r.minimo);
        };
        if self.cuadros % RETRASO != 0 {
            return None;
        }
        match foco {
            Foco::Barrido { proximo, fin, paso, mejor, valor, fino } => {
                let (mejor, valor) = if nitidez > valor { (proximo, nitidez) } else { (mejor, valor) };
                let sigue = proximo.saturating_add(paso);
                if sigue <= fin {
                    self.foco = Some(Foco::Barrido { proximo: sigue, fin, paso, mejor, valor, fino });
                    return Some(sigue);
                }
                if !fino && paso > 1 {
                    let desde = mejor.saturating_sub(paso).max(r.minimo);
                    let hasta = mejor.saturating_add(paso).min(r.maximo);
                    let paso = (paso / 5).max(1);
                    self.foco = Some(Foco::Barrido { proximo: desde, fin: hasta, paso, mejor: desde, valor: 0, fino: true });
                    return Some(desde);
                }
                self.foco = Some(Foco::Quieto { referencia: valor, distintos: 0 });
                Some(mejor)
            }
            Foco::Quieto { referencia, distintos } => {
                let cambio = nitidez.abs_diff(referencia) > referencia / 3;
                let distintos = if cambio { distintos + 1 } else { 0 };
                if distintos >= 8 {
                    self.foco = None;
                } else {
                    self.foco = Some(Foco::Quieto { referencia, distintos });
                }
                None
            }
        }
    }
}
