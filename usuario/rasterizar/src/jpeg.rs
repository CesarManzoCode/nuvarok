//! JPEG (ITU-T T.81) con Huffman: secuencial y progresivo, 8 bits, de 1, 3 o 4
//! componentes, con marcas de reinicio y el marcador de Adobe (RGB, YCbCr, CMYK o
//! YCCK). La codificación aritmética, los 12 bits y el modo sin pérdida no se
//! dibujan y se dice.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::imagen::{pixeles, reservar};
use crate::numeros::{coseno, redondear};

/// Dónde va en el bloque (por filas) cada coeficiente del orden en zigzag (Figura
/// A.6).
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55,
    62, 63,
];

/// Una imagen descodificada: las muestras intercaladas, ya en el espacio de color
/// del documento (RGB si venía en YCbCr).
pub struct Jpeg {
    pub ancho: u32,
    pub alto: u32,
    pub componentes: u8,
    pub datos: Vec<u8>,
    /// Con marcador de Adobe (sus CMYK suelen venir invertidos).
    pub adobe: bool,
}

fn mal(que: &str) -> String {
    format!("JPEG: {}", que)
}

/// Una tabla de Huffman (Anexo C y F.2.2.3).
#[derive(Clone)]
struct Huffman {
    minimo: [i32; 17],
    maximo: [i32; 17],
    primero: [usize; 17],
    valores: Vec<u8>,
}

impl Huffman {
    fn nueva(cuentas: &[u8], valores: &[u8]) -> Huffman {
        let mut h = Huffman { minimo: [0; 17], maximo: [-1; 17], primero: [0; 17], valores: valores.to_vec() };
        let (mut codigo, mut k) = (0i32, 0usize);
        for largo in 1..=16 {
            let n = usize::from(cuentas[largo - 1]);
            if n > 0 {
                h.primero[largo] = k;
                h.minimo[largo] = codigo;
                codigo += n as i32;
                h.maximo[largo] = codigo - 1;
                k += n;
            }
            codigo <<= 1;
        }
        h
    }
}

/// Los bits de un segmento de datos, quitando el byte de relleno tras cada FF.
struct Bits<'a> {
    datos: &'a [u8],
    pos: usize,
    acumulado: u32,
    cuenta: u32,
}

impl Bits<'_> {
    fn bit(&mut self) -> u32 {
        if self.cuenta == 0 {
            let mut b = 0;
            if let Some(&v) = self.datos.get(self.pos) {
                if v != 0xFF {
                    self.pos += 1;
                    b = v;
                } else if self.datos.get(self.pos + 1) == Some(&0) {
                    self.pos += 2;
                    b = 0xFF;
                }
                // Ante un marcador se siguen dando ceros.
            }
            self.acumulado = u32::from(b);
            self.cuenta = 8;
        }
        self.cuenta -= 1;
        (self.acumulado >> self.cuenta) & 1
    }

    fn recibir(&mut self, n: u32) -> i32 {
        let mut v = 0;
        for _ in 0..n.min(16) {
            v = v << 1 | self.bit() as i32;
        }
        v
    }

    /// EXTEND (Figura F.12).
    fn extendido(&mut self, n: u32) -> i32 {
        let v = self.recibir(n);
        if n > 0 && v < 1 << (n - 1) { v - (1 << n) + 1 } else { v }
    }

    fn simbolo(&mut self, h: &Huffman) -> Result<u8, String> {
        let mut codigo = 0i32;
        for largo in 1..=16 {
            codigo = codigo << 1 | self.bit() as i32;
            if codigo <= h.maximo[largo] {
                let i = h.primero[largo] + (codigo - h.minimo[largo]) as usize;
                return h.valores.get(i).copied().ok_or_else(|| mal("tabla de Huffman incoherente"));
            }
        }
        Err(mal("un código de Huffman que no existe"))
    }

    /// Pasa el marcador de reinicio.
    fn reiniciar(&mut self) {
        self.cuenta = 0;
        while self.pos + 1 < self.datos.len() {
            if self.datos[self.pos] == 0xFF && (0xD0..=0xD7).contains(&self.datos[self.pos + 1]) {
                self.pos += 2;
                return;
            }
            if self.datos[self.pos] == 0xFF && !matches!(self.datos[self.pos + 1], 0 | 0xFF) {
                return;
            }
            self.pos += 1;
        }
    }
}

struct Componente {
    id: u8,
    h: usize,
    v: usize,
    cuantos: usize,
    /// Bloques a lo ancho y a lo alto (hasta el MCU entero).
    ancho: usize,
    alto: usize,
    coeficientes: Vec<i16>,
}

struct Marco {
    ancho: u32,
    alto: u32,
    progresivo: bool,
    componentes: Vec<Componente>,
    h_max: usize,
    v_max: usize,
    mcu_x: usize,
    mcu_y: usize,
}

struct Estado {
    cuantizacion: [[u16; 64]; 4],
    continua: [Option<Huffman>; 4],
    alterna: [Option<Huffman>; 4],
    reinicio: usize,
    adobe: Option<u8>,
    marco: Option<Marco>,
}

/// Los parámetros de una pasada.
struct Pasada {
    /// (componente, tabla DC, tabla AC).
    partes: Vec<(usize, usize, usize)>,
    ss: usize,
    se: usize,
    ah: u32,
    al: u32,
}

fn leer_marco(cuerpo: &[u8], progresivo: bool) -> Result<Marco, String> {
    let c: &[u8; 6] = cuerpo.first_chunk().ok_or_else(|| mal("SOF corto"))?;
    if c[0] != 8 {
        return Err(mal("de más de 8 bits por muestra, que no se dibuja"));
    }
    let alto = u32::from(u16::from_be_bytes([c[1], c[2]]));
    let ancho = u32::from(u16::from_be_bytes([c[3], c[4]]));
    let n = usize::from(c[5]);
    if !matches!(n, 1 | 3 | 4) {
        return Err(mal("con un número de componentes que no se dibuja"));
    }
    pixeles(ancho, alto)?;
    let mut componentes = Vec::new();
    for k in 0..n {
        let d: &[u8] = cuerpo.get(6 + 3 * k..9 + 3 * k).ok_or_else(|| mal("SOF corto"))?;
        let (h, v) = (usize::from(d[1] >> 4), usize::from(d[1] & 15));
        if !(1..=4).contains(&h) || !(1..=4).contains(&v) || d[2] > 3 {
            return Err(mal("componente mal descrito"));
        }
        componentes.push(Componente { id: d[0], h, v, cuantos: usize::from(d[2]), ancho: 0, alto: 0, coeficientes: Vec::new() });
    }
    let h_max = componentes.iter().map(|c| c.h).max().unwrap_or(1);
    let v_max = componentes.iter().map(|c| c.v).max().unwrap_or(1);
    let mcu_x = (ancho as usize).div_ceil(8 * h_max);
    let mcu_y = (alto as usize).div_ceil(8 * v_max);
    for c in &mut componentes {
        c.ancho = mcu_x * c.h;
        c.alto = mcu_y * c.v;
        let n = c.ancho * c.alto * 64;
        c.coeficientes.try_reserve_exact(n).map_err(|_| mal("sin memoria para la imagen"))?;
        c.coeficientes.resize(n, 0);
    }
    Ok(Marco { ancho, alto, progresivo, componentes, h_max, v_max, mcu_x, mcu_y })
}

/// Los coeficientes de un bloque en una pasada.
#[allow(clippy::too_many_arguments)]
fn bloque(
    b: &mut Bits<'_>,
    p: &Pasada,
    progresivo: bool,
    dc: Option<&Huffman>,
    ac: Option<&Huffman>,
    prediccion: &mut i32,
    eobrun: &mut u32,
    coef: &mut [i16],
) -> Result<(), String> {
    let falta = || mal("pasada sin su tabla de Huffman");
    if p.ss == 0 {
        if p.ah == 0 {
            let t = u32::from(b.simbolo(dc.ok_or_else(falta)?)?);
            let dif = b.extendido(t.min(16));
            *prediccion = prediccion.wrapping_add(dif);
            coef[0] = (*prediccion << p.al) as i16;
        } else if b.bit() != 0 {
            coef[0] |= 1i16 << p.al;
        }
        if progresivo {
            return Ok(());
        }
    }
    let desde = p.ss.max(1);
    let hasta = if progresivo { p.se } else { 63 };
    if desde > hasta {
        return Ok(());
    }
    let ac = ac.ok_or_else(falta)?;
    if p.ah == 0 {
        if *eobrun > 0 {
            *eobrun -= 1;
            return Ok(());
        }
        let mut k = desde;
        while k <= hasta {
            let rs = b.simbolo(ac)?;
            let (r, s) = (u32::from(rs >> 4), u32::from(rs & 15));
            if s == 0 {
                if r < 15 {
                    if progresivo {
                        *eobrun = (1u32 << r) + b.recibir(r) as u32 - 1;
                    }
                    break;
                }
                k += 16;
                continue;
            }
            k += r as usize;
            let v = b.extendido(s);
            if k <= hasta {
                coef[ZIGZAG[k]] = (v << p.al) as i16;
            }
            k += 1;
        }
        return Ok(());
    }
    // Refinamiento por aproximaciones sucesivas (G.1.2.3).
    let uno = 1i16 << p.al;
    let mut k = desde;
    let corregir = |b: &mut Bits<'_>, c: &mut i16| {
        if b.bit() != 0 && *c & uno == 0 {
            *c = if *c >= 0 { c.saturating_add(uno) } else { c.saturating_sub(uno) };
        }
    };
    if *eobrun == 0 {
        while k <= hasta {
            let rs = b.simbolo(ac)?;
            let (mut r, s) = (u32::from(rs >> 4), rs & 15);
            let mut nuevo = 0i16;
            if s == 0 {
                if r < 15 {
                    *eobrun = (1u32 << r) + b.recibir(r) as u32;
                    break;
                }
            } else {
                nuevo = if b.bit() != 0 { uno } else { -uno };
            }
            // Se saltan `r` ceros, corrigiendo los que ya tenían valor.
            while k <= hasta {
                let c = &mut coef[ZIGZAG[k]];
                if *c != 0 {
                    corregir(b, c);
                } else {
                    if r == 0 {
                        break;
                    }
                    r -= 1;
                }
                k += 1;
            }
            if nuevo != 0 && k <= hasta {
                coef[ZIGZAG[k]] = nuevo;
            }
            k += 1;
        }
    }
    if *eobrun > 0 {
        while k <= hasta {
            let c = &mut coef[ZIGZAG[k]];
            if *c != 0 {
                corregir(b, c);
            }
            k += 1;
        }
        *eobrun -= 1;
    }
    Ok(())
}

/// Descodifica los datos de una pasada; devuelve cuántos bytes usó.
fn pasada(e: &mut Estado, p: &Pasada, datos: &[u8]) -> Result<usize, String> {
    let reinicio = e.reinicio;
    let marco = e.marco.as_mut().ok_or_else(|| mal("SOS antes del SOF"))?;
    let mut b = Bits { datos, pos: 0, acumulado: 0, cuenta: 0 };
    let intercalada = p.partes.len() > 1;
    let (cuantos_x, cuantos_y) = if intercalada {
        (marco.mcu_x, marco.mcu_y)
    } else {
        let c = &marco.componentes[p.partes[0].0];
        let ancho = (marco.ancho as usize * c.h).div_ceil(marco.h_max);
        let alto = (marco.alto as usize * c.v).div_ceil(marco.v_max);
        (ancho.div_ceil(8), alto.div_ceil(8))
    };
    let mut prediccion = [0i32; 4];
    let mut eobrun = 0;
    let mut hechos = 0usize;
    for my in 0..cuantos_y {
        for mx in 0..cuantos_x {
            if reinicio != 0 && hechos != 0 && hechos % reinicio == 0 {
                b.reiniciar();
                prediccion = [0; 4];
                eobrun = 0;
            }
            hechos += 1;
            for (k, &(i, dc, ac)) in p.partes.iter().enumerate() {
                let c = &mut marco.componentes[i];
                let (h, v) = if intercalada { (c.h, c.v) } else { (1, 1) };
                for by in 0..v {
                    for bx in 0..h {
                        let (x, y) = if intercalada { (mx * h + bx, my * v + by) } else { (mx, my) };
                        let ini = (y * c.ancho + x) * 64;
                        let Some(coef) = c.coeficientes.get_mut(ini..ini + 64) else { continue };
                        bloque(
                            &mut b,
                            p,
                            marco.progresivo,
                            e.continua[dc].as_ref(),
                            e.alterna[ac].as_ref(),
                            &mut prediccion[k.min(3)],
                            &mut eobrun,
                            coef,
                        )?;
                    }
                }
            }
        }
        // Los datos se acabaron: se dibuja lo que haya.
        if b.pos >= datos.len() {
            break;
        }
    }
    Ok(b.pos)
}

/// La transformada inversa de un bloque (A.3.3) en punto fijo, a muestras de 8 bits.
fn inversa(coef: &[i16], cuantos: &[u16; 64], tabla: &[[i32; 8]; 8], salida: &mut [u8], paso: usize) {
    let mut f = [0i32; 64];
    for k in 0..64 {
        // La tabla de cuantización viene en zigzag.
        let n = ZIGZAG[k];
        f[n] = (i32::from(coef[n]) * i32::from(cuantos[k])).clamp(-32768, 32767);
    }
    let mut t = [0i32; 64];
    for u in 0..8 {
        // Por columnas.
        let col: [i32; 8] = core::array::from_fn(|v| f[v * 8 + u]);
        for y in 0..8 {
            let s: i64 = (0..8).map(|v| i64::from(tabla[y][v]) * i64::from(col[v])).sum();
            t[y * 8 + u] = ((s + (1 << 9)) >> 10) as i32;
        }
    }
    for y in 0..8 {
        for x in 0..8 {
            let s: i64 = (0..8).map(|u| i64::from(tabla[x][u]) * i64::from(t[y * 8 + u])).sum();
            let v = ((s + (1 << 15)) >> 16) + 128;
            if let Some(p) = salida.get_mut(y * paso + x) {
                *p = v.clamp(0, 255) as u8;
            }
        }
    }
}

/// Las muestras de cada componente y su armado en la imagen.
fn armar(marco: &Marco, cuantizacion: &[[u16; 64]; 4], adobe: Option<u8>) -> Result<Jpeg, String> {
    // tabla[x][u] = C(u)/2 · cos((2x+1)uπ/16), por 2^13.
    let tabla: [[i32; 8]; 8] = core::array::from_fn(|x| {
        core::array::from_fn(|u| {
            let c = if u == 0 { core::f64::consts::FRAC_1_SQRT_2 } else { 1.0 };
            let a = (2 * x + 1) as f64 * u as f64 * core::f64::consts::PI / 16.0;
            redondear(c / 2.0 * coseno(a) * 8192.0) as i32
        })
    });
    let mut planos = Vec::new();
    for c in &marco.componentes {
        let (w, h) = (c.ancho * 8, c.alto * 8);
        let mut plano = reservar(w * h)?;
        for by in 0..c.alto {
            for bx in 0..c.ancho {
                let ini = (by * c.ancho + bx) * 64;
                inversa(&c.coeficientes[ini..ini + 64], &cuantizacion[c.cuantos], &tabla, &mut plano[by * 8 * w + bx * 8..], w);
            }
        }
        planos.push(plano);
    }
    let n = marco.componentes.len();
    let (ancho, alto) = (marco.ancho as usize, marco.alto as usize);
    let mut datos = reservar(ancho * alto * n)?;
    for (i, c) in marco.componentes.iter().enumerate() {
        let w = c.ancho * 8;
        let plano = &planos[i];
        // El píxel de origen de cada columna.
        let columnas: Vec<usize> = (0..ancho).map(|x| (x * c.h / marco.h_max).min(w - 1)).collect();
        for y in 0..alto {
            let sy = (y * c.v / marco.v_max).min(c.alto * 8 - 1);
            let fila = &plano[sy * w..(sy + 1) * w];
            for (x, &sx) in columnas.iter().enumerate() {
                datos[(y * ancho + x) * n + i] = fila[sx];
            }
        }
    }
    // Qué son esos componentes.
    let rgb_nombrado = n == 3 && marco.componentes.iter().map(|c| c.id).eq([b'R', b'G', b'B']);
    let ycc = match (n, adobe) {
        (3, Some(t)) => t == 1,
        (3, None) => !rgb_nombrado,
        (4, Some(t)) => t == 2,
        _ => false,
    };
    if ycc {
        for p in datos.chunks_exact_mut(n) {
            // BT.601 de rango completo (JFIF).
            let (y, cb, cr) = (i32::from(p[0]), i32::from(p[1]) - 128, i32::from(p[2]) - 128);
            let r = y + ((91_881 * cr + 32_768) >> 16);
            let g = y - ((22_554 * cb + 46_802 * cr + 32_768) >> 16);
            let b = y + ((116_130 * cb + 32_768) >> 16);
            p[0] = r.clamp(0, 255) as u8;
            p[1] = g.clamp(0, 255) as u8;
            p[2] = b.clamp(0, 255) as u8;
            if n == 4 {
                // YCCK: los tres primeros dan el RGB complementario de CMY.
                p[0] = 255 - p[0];
                p[1] = 255 - p[1];
                p[2] = 255 - p[2];
            }
        }
    }
    Ok(Jpeg { ancho: marco.ancho, alto: marco.alto, componentes: n as u8, datos, adobe: adobe.is_some() })
}

pub fn descodificar(datos: &[u8]) -> Result<Jpeg, String> {
    if !datos.starts_with(&[0xFF, 0xD8]) {
        return Err(mal("sin su marca de inicio"));
    }
    let mut e = Estado {
        cuantizacion: [[0; 64]; 4],
        continua: [None, None, None, None],
        alterna: [None, None, None, None],
        reinicio: 0,
        adobe: None,
        marco: None,
    };
    let mut pos = 2;
    let mut pasadas = 0;
    loop {
        // El siguiente marcador, saltando el relleno.
        while pos < datos.len() && datos[pos] != 0xFF {
            pos += 1;
        }
        while pos < datos.len() && datos[pos] == 0xFF {
            pos += 1;
        }
        let Some(&marca) = datos.get(pos) else { break };
        pos += 1;
        match marca {
            0xD9 => break,
            0x00 | 0x01 | 0xD0..=0xD8 => continue,
            _ => {}
        }
        let largo = datos.get(pos..pos + 2).map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])));
        let Some(largo) = largo.filter(|&n| n >= 2) else { break };
        let cuerpo = datos.get(pos + 2..pos + largo).unwrap_or(&datos[(pos + 2).min(datos.len())..]);
        pos += largo;
        match marca {
            0xC0 | 0xC1 => e.marco = Some(leer_marco(cuerpo, false)?),
            0xC2 => e.marco = Some(leer_marco(cuerpo, true)?),
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                return Err(mal("un modo (sin pérdida, jerárquico o aritmético) que no se dibuja"));
            }
            0xC4 => {
                let mut r = cuerpo;
                while r.len() >= 17 {
                    let (clase, id) = (r[0] >> 4, usize::from(r[0] & 15));
                    let cuentas = &r[1..17];
                    let n: usize = cuentas.iter().map(|&c| usize::from(c)).sum();
                    let valores = r.get(17..17 + n).ok_or_else(|| mal("DHT corto"))?;
                    if id > 3 || clase > 1 || n > 256 {
                        return Err(mal("tabla de Huffman que no existe"));
                    }
                    let t = Huffman::nueva(cuentas, valores);
                    if clase == 0 { e.continua[id] = Some(t) } else { e.alterna[id] = Some(t) }
                    r = &r[17 + n..];
                }
            }
            0xDB => {
                let mut r = cuerpo;
                while let Some((&c, resto)) = r.split_first() {
                    let (precision, id) = (c >> 4, usize::from(c & 15));
                    let n = if precision == 0 { 64 } else { 128 };
                    let t = resto.get(..n).ok_or_else(|| mal("DQT corto"))?;
                    if id > 3 {
                        return Err(mal("tabla de cuantización que no existe"));
                    }
                    for k in 0..64 {
                        e.cuantizacion[id][k] =
                            if precision == 0 { u16::from(t[k]) } else { u16::from_be_bytes([t[2 * k], t[2 * k + 1]]) };
                    }
                    r = &resto[n..];
                }
            }
            0xDD => {
                e.reinicio = cuerpo.first_chunk::<2>().map_or(0, |b| usize::from(u16::from_be_bytes(*b)));
            }
            0xEE => {
                if cuerpo.len() >= 12 && cuerpo.starts_with(b"Adobe") {
                    e.adobe = Some(cuerpo[11]);
                }
            }
            0xDA => {
                let marco = e.marco.as_ref().ok_or_else(|| mal("SOS antes del SOF"))?;
                let n = usize::from(*cuerpo.first().ok_or_else(|| mal("SOS corto"))?);
                if !(1..=4).contains(&n) {
                    return Err(mal("SOS mal formado"));
                }
                let mut partes = Vec::new();
                for k in 0..n {
                    let d = cuerpo.get(1 + 2 * k..3 + 2 * k).ok_or_else(|| mal("SOS corto"))?;
                    let i = marco
                        .componentes
                        .iter()
                        .position(|c| c.id == d[0])
                        .ok_or_else(|| mal("SOS nombra un componente que no existe"))?;
                    partes.push((i, usize::from(d[1] >> 4) & 3, usize::from(d[1] & 15) & 3));
                }
                let f = cuerpo.get(1 + 2 * n..4 + 2 * n).ok_or_else(|| mal("SOS corto"))?;
                let p = Pasada {
                    partes,
                    ss: usize::from(f[0]).min(63),
                    se: usize::from(f[1]).min(63),
                    ah: u32::from(f[2] >> 4).min(13),
                    al: u32::from(f[2] & 15).min(13),
                };
                pasadas += 1;
                if pasadas > 256 {
                    break;
                }
                let resto = datos.get(pos..).unwrap_or(&[]);
                pos += pasada(&mut e, &p, resto)?;
            }
            _ => {}
        }
    }
    let marco = e.marco.as_ref().filter(|_| pasadas > 0).ok_or_else(|| mal("sin datos de imagen"))?;
    armar(marco, &e.cuantizacion, e.adobe)
}
