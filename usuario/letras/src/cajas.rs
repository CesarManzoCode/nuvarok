//! Las cajas, bloques, sombras, braille y triángulos de powerline, dibujados por
//! programa al tamaño de la celda: así unen exacto entre celdas, con cualquier
//! letra. Solo enteros, sin reservar memoria.

use dibujo::{Lienzo, Rect};

/// Brazos de U+2500 a U+257F, dos bits cada uno (arriba, abajo, izquierda,
/// derecha): 0 ninguno, 1 fino, 2 grueso, 3 doble.
const BRAZOS: [u8; 128] = [
    0x50, 0xa0, 0x05, 0x0a, 0x50, 0xa0, 0x05, 0x0a, 0x50, 0xa0, 0x05, 0x0a, 0x44, 0x84, 0x48, 0x88,
    0x14, 0x24, 0x18, 0x28, 0x41, 0x81, 0x42, 0x82, 0x11, 0x21, 0x12, 0x22, 0x45, 0x85, 0x46, 0x49,
    0x4a, 0x86, 0x89, 0x8a, 0x15, 0x25, 0x16, 0x19, 0x1a, 0x26, 0x29, 0x2a, 0x54, 0x64, 0x94, 0xa4,
    0x58, 0x68, 0x98, 0xa8, 0x51, 0x61, 0x91, 0xa1, 0x52, 0x62, 0x92, 0xa2, 0x55, 0x65, 0x95, 0xa5,
    0x56, 0x59, 0x5a, 0x66, 0x96, 0x69, 0x99, 0xa6, 0xa9, 0x6a, 0x9a, 0xaa, 0x50, 0xa0, 0x05, 0x0a,
    0xf0, 0x0f, 0xc4, 0x4c, 0xcc, 0x34, 0x1c, 0x3c, 0xc1, 0x43, 0xc3, 0x31, 0x13, 0x33, 0xc5, 0x4f,
    0xcf, 0x35, 0x1f, 0x3f, 0xf4, 0x5c, 0xfc, 0xf1, 0x53, 0xf3, 0xf5, 0x5f, 0xff, 0x44, 0x14, 0x11,
    0x41, 0x00, 0x00, 0x00, 0x10, 0x01, 0x40, 0x04, 0x20, 0x02, 0x80, 0x08, 0x90, 0x09, 0x60, 0x06,
];

/// Si el carácter se dibuja aquí.
pub fn es_de_celda(c: char) -> bool {
    matches!(c, '\u{2500}'..='\u{259F}' | '\u{2800}'..='\u{28FF}' | '\u{E0B0}'..='\u{E0BF}')
}

/// Dibuja `c` llenando `r`. `false` si no es de los que se dibujan aquí.
pub fn dibujar(l: &mut Lienzo<'_>, r: Rect, c: char, color: u32) -> bool {
    if r.vacio() || !es_de_celda(c) {
        return false;
    }
    let u = u32::from(c);
    match u {
        0x256D..=0x2570 => arco(l, r, u - 0x256D, color),
        0x2571..=0x2573 => {
            if u != 0x2572 {
                diagonal(l, r, true, color);
            }
            if u != 0x2571 {
                diagonal(l, r, false, color);
            }
        }
        0x2500..=0x257F => lineas(l, r, u, color),
        0x2580..=0x259F => bloque(l, r, u, color),
        0x2800..=0x28FF => braille(l, r, (u - 0x2800) as u8, color),
        _ => powerline(l, r, u, color),
    }
    true
}

fn grosor(r: Rect) -> i32 {
    (r.ancho / 8).max(1)
}

fn lineas(l: &mut Lienzo<'_>, r: Rect, u: u32, color: u32) {
    let brazos = BRAZOS[(u - 0x2500) as usize];
    let (arriba, abajo, izq, der) = (brazos & 3, brazos >> 2 & 3, brazos >> 4 & 3, brazos >> 6 & 3);
    let (w, h, a) = (r.ancho, r.alto, grosor(r));
    let (vx, hy) = ((w - a) / 2, (h - a) / 2);
    let ancho_de = |b: u8| match b {
        1 => a,
        2 => 2 * a,
        _ => 0,
    };
    let (tv, th) = (ancho_de(arriba).max(ancho_de(abajo)), ancho_de(izq).max(ancho_de(der)));
    let vertical_doble = arriba == 3 || abajo == 3;
    let horizontal_doble = izq == 3 || der == 3;
    let mut llenos = [Rect::default(); 4];
    let mut huecos = [Rect::default(); 4];
    let banda = |x0: i32, y0: i32, x1: i32, y1: i32| Rect::nuevo(x0, y0, x1 - x0, y1 - y0);
    // Los dobles: una banda de tres a la que se le vacía el centro.
    if arriba == 3 {
        llenos[0] = banda(vx - a, 0, vx + 2 * a, hy + 2 * a);
        huecos[0] = banda(vx, 0, vx + a, hy + a);
    }
    if abajo == 3 {
        llenos[1] = banda(vx - a, hy - a, vx + 2 * a, h);
        huecos[1] = banda(vx, hy, vx + a, h);
    }
    if izq == 3 {
        llenos[2] = banda(0, hy - a, vx + 2 * a, hy + 2 * a);
        huecos[2] = banda(0, hy, vx + a, hy + a);
    }
    if der == 3 {
        llenos[3] = banda(vx - a, hy - a, w, hy + 2 * a);
        huecos[3] = banda(vx, hy, w, hy + a);
    }
    // Los sencillos llegan hasta donde se cruzan: a `antes` desde el principio de su
    // eje, o desde `despues` hasta el final.
    let hasta = |doble: bool, opuesto: bool, ambos: bool, centro: i32, largo: i32, cruce: i32, propio: i32| {
        if doble {
            if opuesto { centro + a } else if ambos { centro } else { centro + 2 * a }
        } else {
            let t = if cruce > 0 { cruce } else { propio };
            (largo - t) / 2 + t
        }
    };
    let desde = |doble: bool, opuesto: bool, ambos: bool, centro: i32, largo: i32, cruce: i32, propio: i32| {
        if doble {
            if opuesto { centro } else if ambos { centro + a } else { centro - a }
        } else {
            (largo - if cruce > 0 { cruce } else { propio }) / 2
        }
    };
    let mut finos = [Rect::default(); 4];
    let ambos_v = arriba == 3 && abajo == 3;
    let ambos_h = izq == 3 && der == 3;
    if arriba == 1 || arriba == 2 {
        let t = ancho_de(arriba);
        let fin = hasta(horizontal_doble, abajo != 0, ambos_h, hy, h, th, t);
        finos[0] = Rect::nuevo((w - t) / 2, 0, t, fin);
    }
    if abajo == 1 || abajo == 2 {
        let t = ancho_de(abajo);
        let ini = desde(horizontal_doble, arriba != 0, ambos_h, hy, h, th, t);
        finos[1] = Rect::nuevo((w - t) / 2, ini, t, h - ini);
    }
    if izq == 1 || izq == 2 {
        let t = ancho_de(izq);
        let fin = hasta(vertical_doble, der != 0, ambos_v, vx, w, tv, t);
        finos[2] = Rect::nuevo(0, (h - t) / 2, fin, t);
    }
    if der == 1 || der == 2 {
        let t = ancho_de(der);
        let ini = desde(vertical_doble, izq != 0, ambos_v, vx, w, tv, t);
        finos[3] = Rect::nuevo(ini, (h - t) / 2, w - ini, t);
    }
    // Las líneas de rayas.
    let rayas = match u {
        0x2504..=0x2507 => 3,
        0x2508..=0x250B => 4,
        0x254C..=0x254F => 2,
        _ => 0,
    };
    let de_pie = arriba != 0;
    for y in 0..h {
        for x in 0..w {
            let en = |c: &Rect| c.contiene(x, y);
            let puesto = (llenos.iter().any(en) && !huecos.iter().any(en)) || finos.iter().any(en);
            let (p, largo) = if de_pie { (y, h) } else { (x, w) };
            if puesto && (rayas == 0 || (p * rayas * 4 / largo) % 4 != 3) {
                l.punto(r.x + x, r.y + y, color, 255);
            }
        }
    }
}

/// Pinta cada píxel según cuántas de sus 16 muestras (en octavos de píxel desde la
/// esquina de la celda) están dentro.
fn por_muestras(l: &mut Lienzo<'_>, r: Rect, color: u32, dentro: impl Fn(i64, i64) -> bool) {
    for y in 0..r.alto {
        for x in 0..r.ancho {
            let mut n = 0;
            for my in [1, 3, 5, 7] {
                for mx in [1, 3, 5, 7] {
                    n += u32::from(dentro(i64::from(x * 8 + mx), i64::from(y * 8 + my)));
                }
            }
            if n > 0 {
                l.punto(r.x + x, r.y + y, color, n * 255 / 16);
            }
        }
    }
}

/// Si (x, y) está a `medio` o menos del segmento de a a b.
fn cerca(x: i64, y: i64, a: (i64, i64), b: (i64, i64), medio: i64) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let largo2 = dx * dx + dy * dy;
    let t = (x - a.0) * dx + (y - a.1) * dy;
    if largo2 == 0 || t < 0 || t > largo2 {
        return false;
    }
    let cruz = (x - a.0) * dy - (y - a.1) * dx;
    cruz * cruz <= medio * medio * largo2
}

/// ╭ ╮ ╯ ╰: un cuarto de círculo y sus dos rectas hasta los bordes.
fn arco(l: &mut Lienzo<'_>, r: Rect, cual: u32, color: u32) {
    let a = grosor(r);
    let (w, h) = (i64::from(r.ancho) * 8, i64::from(r.alto) * 8);
    let medio = i64::from(a) * 4;
    let cx = i64::from((r.ancho - a) / 2) * 8 + medio;
    let cy = i64::from((r.alto - a) / 2) * 8 + medio;
    let radio = (w.min(h) / 2).max(medio);
    // Hacia dónde salen: ╭ abajo y derecha, ╮ abajo e izquierda, ╯ arriba e
    // izquierda, ╰ arriba y derecha.
    let sx: i64 = if cual == 0 || cual == 3 { 1 } else { -1 };
    let sy: i64 = if cual <= 1 { 1 } else { -1 };
    let (ox, oy) = (cx + sx * radio, cy + sy * radio);
    por_muestras(l, r, color, |x, y| {
        let (dx, dy) = ((x - ox) * sx, (y - oy) * sy);
        if dx <= 0 && dy <= 0 {
            let d2 = dx * dx + dy * dy;
            return d2 <= (radio + medio) * (radio + medio) && d2 >= (radio - medio) * (radio - medio);
        }
        let en_vertical = (x - cx).abs() <= medio && (y - oy) * sy > 0;
        let en_horizontal = (y - cy).abs() <= medio && (x - ox) * sx > 0;
        en_vertical || en_horizontal
    });
}

/// `subiendo` es ╱.
fn diagonal(l: &mut Lienzo<'_>, r: Rect, subiendo: bool, color: u32) {
    let (w, h) = (i64::from(r.ancho) * 8, i64::from(r.alto) * 8);
    let medio = i64::from(grosor(r)) * 4;
    let (a, b) = if subiendo { ((0, h), (w, 0)) } else { ((0, 0), (w, h)) };
    por_muestras(l, r, color, |x, y| cerca(x, y, a, b, medio));
}

fn con_alfa(color: u32, cuartos: u32) -> u32 {
    (color & 0x00ff_ffff) | (((color >> 24) * cuartos / 4) << 24)
}

fn bloque(l: &mut Lienzo<'_>, r: Rect, u: u32, color: u32) {
    let (w, h) = (r.ancho, r.alto);
    // El mismo redondeo en todos, para que casen.
    let ax = |k: i32| (w * k + 4) / 8;
    let ay = |k: i32| (h * k + 4) / 8;
    let mut llenar = |x0: i32, y0: i32, x1: i32, y1: i32, c: u32| l.llenar(Rect::nuevo(r.x + x0, r.y + y0, x1 - x0, y1 - y0), c);
    match u {
        0x2580 => llenar(0, 0, w, ay(4), color),
        0x2581..=0x2588 => llenar(0, ay(8 - (u - 0x2580) as i32), w, h, color),
        0x2589..=0x258F => llenar(0, 0, ax(8 - (u - 0x2588) as i32), h, color),
        0x2590 => llenar(ax(4), 0, w, h, color),
        0x2591..=0x2593 => llenar(0, 0, w, h, con_alfa(color, u - 0x2590)),
        0x2594 => llenar(0, 0, w, ay(1), color),
        0x2595 => llenar(ax(7), 0, w, h, color),
        _ => {
            // Cuadrantes: 1 arriba izquierda, 2 arriba derecha, 4 abajo izquierda, 8 abajo derecha.
            const CUADRANTES: [u8; 10] = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14];
            let q = CUADRANTES[((u - 0x2596) as usize).min(9)];
            let (mx, my) = (ax(4), ay(4));
            for (bit, x0, y0, x1, y1) in [(1, 0, 0, mx, my), (2, mx, 0, w, my), (4, 0, my, mx, h), (8, mx, my, w, h)] {
                if q & bit != 0 {
                    llenar(x0, y0, x1, y1, color);
                }
            }
        }
    }
}

fn braille(l: &mut Lienzo<'_>, r: Rect, puntos: u8, color: u32) {
    /// (columna, fila) de cada bit.
    const LUGARES: [(i32, i32); 8] = [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3)];
    let lado = (r.ancho / 4).min(r.alto / 8).max(1);
    for (bit, (c, f)) in LUGARES.iter().enumerate() {
        if puntos & (1 << bit) != 0 {
            let x = r.x + r.ancho * (2 * c + 1) / 4 - lado / 2;
            let y = r.y + r.alto * (2 * f + 1) / 8 - lado / 2;
            l.redondo(Rect::nuevo(x, y, lado, lado), if lado >= 3 { lado / 2 } else { 0 }, color);
        }
    }
}

fn powerline(l: &mut Lienzo<'_>, r: Rect, u: u32, color: u32) {
    let (w, h) = (i64::from(r.ancho) * 8, i64::from(r.alto) * 8);
    let medio = i64::from(grosor(r)) * 4;
    match u {
        // Puntas de flecha, llenas y en línea.
        0xE0B0 => por_muestras(l, r, color, |x, y| x * h <= w * (h - (2 * y - h).abs())),
        0xE0B2 => por_muestras(l, r, color, |x, y| (w - x) * h <= w * (h - (2 * y - h).abs())),
        0xE0B1 => por_muestras(l, r, color, |x, y| cerca(x, y, (0, 0), (w, h / 2), medio) || cerca(x, y, (w, h / 2), (0, h), medio)),
        0xE0B3 => por_muestras(l, r, color, |x, y| cerca(x, y, (w, 0), (0, h / 2), medio) || cerca(x, y, (0, h / 2), (w, h), medio)),
        // Medias elipses.
        0xE0B4..=0xE0B7 => {
            let derecha = u < 0xE0B6;
            let llena = u == 0xE0B4 || u == 0xE0B6;
            por_muestras(l, r, color, |x, y| {
                let x = if derecha { x } else { w - x };
                let dy = 2 * y - h;
                let en = |ancho: i64, alto: i64| ancho > 0 && alto > 0 && (x * x) * (alto * alto) + (dy * dy) * (ancho * ancho) <= ancho * ancho * alto * alto;
                en(w, h) && (llena || !en(w - 2 * medio, h - 4 * medio))
            });
        }
        // Medias celdas en diagonal.
        0xE0B8 => por_muestras(l, r, color, |x, y| x * h <= y * w),
        0xE0BA => por_muestras(l, r, color, |x, y| (w - x) * h <= y * w),
        0xE0BC => por_muestras(l, r, color, |x, y| x * h <= (h - y) * w),
        0xE0BE => por_muestras(l, r, color, |x, y| (w - x) * h <= (h - y) * w),
        0xE0B9 | 0xE0BF => diagonal(l, r, false, color),
        _ => diagonal(l, r, true, color),
    }
}
