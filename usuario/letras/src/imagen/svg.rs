//! SVG: formas, trazados, transformaciones, grupos, `use`, degradados, opacidad y
//! texto simple. No hay recortes, máscaras, patrones ni filtros, y la opacidad de un
//! grupo se aplica a cada una de sus figuras. La coma flotante es por software, pero
//! esto se dibuja una vez y se guarda.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use dibujo::mezclar;
use rasterizar::camino::{Camino, Extremo, Matriz, Pluma, Poligonos, Union, trazar};
use rasterizar::fuentes::{Estilo as EstiloDeLetra, del_sistema};
use rasterizar::lienzo::{Regla, cobertura};
use rasterizar::numeros::{arcotangente2, coseno, piso, raiz, seno};

use super::{Imagenes, lienzo, medidas};

const PI: f64 = core::f64::consts::PI;
const MAX_BYTES: usize = 8 << 20;
const MAX_ELEMENTOS: usize = 20_000;
const MAX_HONDURA: usize = 32;
/// Tramos de camino y píxeles pintados que admite un dibujo.
const MAX_TRAMOS: usize = 60_000;
const MAX_PINTADOS: usize = 256 << 20;
const MAX_LADO_SVG: f64 = 4096.0;

/// Si parece un SVG.
pub(super) fn parece(datos: &[u8]) -> bool {
    let d = datos.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(datos);
    let Some(i) = d.iter().position(|b| !b.is_ascii_whitespace()) else { return false };
    d[i] == b'<' && d[i..].iter().take(4096).copied().collect::<Vec<u8>>().windows(4).any(|w| w == b"<svg")
}

// ---- XML ----

#[derive(Default)]
struct Nodo {
    nombre: String,
    atributos: Vec<(String, String)>,
    hijos: Vec<usize>,
    /// El texto suelto, como hijo, tiene el nombre vacío.
    texto: String,
}

impl Nodo {
    fn atributo(&self, n: &str) -> Option<&str> {
        self.atributos.iter().find(|a| a.0 == n).map(|a| a.1.as_str())
    }
}

fn entidades(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    let mut resto = t;
    while let Some(i) = resto.find('&') {
        s.push_str(&resto[..i]);
        resto = &resto[i..];
        let fin = resto.bytes().take(12).position(|b| b == b';');
        let c = fin.and_then(|f| match &resto[1..f] {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e => {
                let n = e.strip_prefix('#')?;
                let v = match n.strip_prefix('x') {
                    Some(h) => u32::from_str_radix(h, 16).ok()?,
                    None => n.parse().ok()?,
                };
                char::from_u32(v)
            }
        });
        match (c, fin) {
            (Some(c), Some(f)) => {
                s.push(c);
                resto = &resto[f + 1..];
            }
            _ => {
                s.push('&');
                resto = &resto[1..];
            }
        }
    }
    s.push_str(resto);
    s
}

/// El árbol: el nodo 0 es la raíz de todo.
fn leer_xml(t: &str) -> Vec<Nodo> {
    let mut nodos = alloc::vec![Nodo::default()];
    let mut abiertos = alloc::vec![0usize];
    // Los que pasan de la hondura se cuentan para cerrarlos sin más.
    let mut de_mas = 0usize;
    let mut resto = t;
    let agregar = |nodos: &mut Vec<Nodo>, padre: usize, n: Nodo| {
        nodos.push(n);
        let k = nodos.len() - 1;
        nodos[padre].hijos.push(k);
        k
    };
    let saltar = |r: &str, hasta: &str| r.find(hasta).map_or(r.len(), |i| i + hasta.len());
    while !resto.is_empty() && nodos.len() < MAX_ELEMENTOS {
        let padre = abiertos.last().copied().unwrap_or(0);
        if !resto.starts_with('<') {
            let i = resto.find('<').unwrap_or(resto.len());
            if !resto[..i].trim().is_empty() {
                agregar(&mut nodos, padre, Nodo { texto: entidades(&resto[..i]), ..Nodo::default() });
            }
            resto = &resto[i..];
        } else if resto.starts_with("<!--") {
            resto = &resto[saltar(resto, "-->")..];
        } else if let Some(r) = resto.strip_prefix("<![CDATA[") {
            let i = r.find("]]>").unwrap_or(r.len());
            agregar(&mut nodos, padre, Nodo { texto: String::from(&r[..i]), ..Nodo::default() });
            resto = &r[saltar(r, "]]>")..];
        } else if resto.starts_with("<?") {
            resto = &resto[saltar(resto, "?>")..];
        } else if resto.starts_with("<!") {
            let corchete = resto.find('[').is_some_and(|c| resto.find('>').is_none_or(|m| c < m));
            resto = &resto[saltar(resto, if corchete { "]>" } else { ">" })..];
        } else if resto.starts_with("</") {
            resto = &resto[saltar(resto, ">")..];
            if de_mas > 0 {
                de_mas -= 1;
            } else if abiertos.len() > 1 {
                abiertos.pop();
            }
        } else {
            let r = &resto[1..];
            let i = r.find(|c: char| c.is_whitespace() || c == '/' || c == '>').unwrap_or(r.len());
            let nombre = r[..i].strip_prefix("svg:").unwrap_or(&r[..i]);
            let mut n = Nodo { nombre: String::from(nombre), ..Nodo::default() };
            let mut r = &r[i..];
            let mut vacio = false;
            loop {
                r = r.trim_start();
                if let Some(x) = r.strip_prefix("/>") {
                    (r, vacio) = (x, true);
                    break;
                }
                if let Some(x) = r.strip_prefix('>') {
                    r = x;
                    break;
                }
                let Some(igual) = r.find(['=', '>']) else {
                    r = "";
                    break;
                };
                if r.as_bytes()[igual] == b'>' {
                    vacio = r[..igual].ends_with('/');
                    r = &r[igual + 1..];
                    break;
                }
                let clave = r[..igual].trim();
                let v = r[igual + 1..].trim_start();
                let Some(comilla) = v.chars().next().filter(|&c| c == '"' || c == '\'') else {
                    r = v;
                    continue;
                };
                let v = &v[1..];
                let fin = v.find(comilla).unwrap_or(v.len());
                if n.atributos.len() < 128 {
                    n.atributos.push((String::from(clave), entidades(&v[..fin])));
                }
                r = v.get(fin + 1..).unwrap_or("");
            }
            resto = r;
            let k = agregar(&mut nodos, padre, n);
            if !vacio {
                if abiertos.len() <= MAX_HONDURA {
                    abiertos.push(k);
                } else {
                    de_mas += 1;
                }
            }
        }
    }
    nodos
}

// ---- Números, medidas, colores ----

/// Los números de una lista, separados por blancos, comas o su propio signo.
struct Numeros<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Numeros<'a> {
    fn de(t: &'a str) -> Self {
        Numeros { b: t.as_bytes(), i: 0 }
    }

    fn separar(&mut self) {
        while self.b.get(self.i).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') {
            self.i += 1;
        }
    }

    fn numero(&mut self) -> Option<f64> {
        self.separar();
        let desde = self.i;
        let signo = match self.b.get(self.i) {
            Some(b'-') => {
                self.i += 1;
                -1.0
            }
            Some(b'+') => {
                self.i += 1;
                1.0
            }
            _ => 1.0,
        };
        let mut v = 0.0f64;
        let mut hay = false;
        let mut escala = 1.0;
        let mut punto = false;
        while let Some(&c) = self.b.get(self.i) {
            match c {
                b'0'..=b'9' => {
                    hay = true;
                    if v < 1e15 {
                        v = v * 10.0 + f64::from(c - b'0');
                        if punto {
                            escala *= 10.0;
                        }
                    } else if !punto {
                        escala /= 10.0;
                    }
                }
                b'.' if !punto => punto = true,
                _ => break,
            }
            self.i += 1;
        }
        if !hay {
            self.i = desde;
            return None;
        }
        v /= escala;
        if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
            let mut j = self.i + 1;
            let menos = self.b.get(j) == Some(&b'-');
            if matches!(self.b.get(j), Some(b'-' | b'+')) {
                j += 1;
            }
            if self.b.get(j).is_some_and(u8::is_ascii_digit) {
                let mut e = 0;
                while let Some(&c) = self.b.get(j).filter(|c| c.is_ascii_digit()) {
                    e = (e * 10 + i32::from(c - b'0')).min(30);
                    j += 1;
                }
                for _ in 0..e {
                    if menos { v /= 10.0 } else { v *= 10.0 }
                }
                self.i = j;
            }
        }
        Some((signo * v).clamp(-1e7, 1e7))
    }

    /// Una bandera de arco: un solo 0 o 1.
    fn bandera(&mut self) -> Option<bool> {
        self.separar();
        let c = *self.b.get(self.i)?;
        if c != b'0' && c != b'1' {
            return None;
        }
        self.i += 1;
        Some(c == b'1')
    }

    fn varios<const N: usize>(&mut self) -> Option<[f64; N]> {
        let mut v = [0.0; N];
        for x in &mut v {
            *x = self.numero()?;
        }
        Some(v)
    }
}

/// Una medida con su unidad; `base` es lo que vale el 100 %.
fn medida(t: &str, base: f64, em: f64) -> Option<f64> {
    let mut n = Numeros::de(t);
    let v = n.numero()?;
    let unidad = t.get(n.i..).unwrap_or("").trim();
    Some(v * match unidad {
        "%" => base / 100.0,
        "pt" => 4.0 / 3.0,
        "pc" => 16.0,
        "mm" => 96.0 / 25.4,
        "cm" => 96.0 / 2.54,
        "in" => 96.0,
        "em" => em,
        "ex" => em / 2.0,
        _ => 1.0,
    })
}

const NOMBRES: [(&str, u32); 36] = [
    ("aqua", 0x00ffff), ("beige", 0xf5f5dc), ("black", 0x000000), ("blue", 0x0000ff), ("brown", 0xa52a2a),
    ("coral", 0xff7f50), ("crimson", 0xdc143c), ("cyan", 0x00ffff), ("darkblue", 0x00008b), ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400), ("darkred", 0x8b0000), ("fuchsia", 0xff00ff), ("gold", 0xffd700), ("gray", 0x808080),
    ("green", 0x008000), ("grey", 0x808080), ("indigo", 0x4b0082), ("lightblue", 0xadd8e6), ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90), ("lime", 0x00ff00), ("magenta", 0xff00ff), ("maroon", 0x800000), ("navy", 0x000080),
    ("olive", 0x808000), ("orange", 0xffa500), ("pink", 0xffc0cb), ("purple", 0x800080), ("red", 0xff0000),
    ("silver", 0xc0c0c0), ("teal", 0x008080), ("violet", 0xee82ee), ("white", 0xffffff), ("whitesmoke", 0xf5f5f5),
    ("yellow", 0xffff00),
];

/// Un color a ARGB.
fn color(t: &str) -> Option<u32> {
    let t = t.trim();
    if let Some(h) = t.strip_prefix('#') {
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(h, 16).ok()?;
        let d = |k: u32| (v >> k & 15) * 17;
        return match h.len() {
            3 => Some(0xFF00_0000 | d(8) << 16 | d(4) << 8 | d(0)),
            4 => Some(d(0) << 24 | d(12) << 16 | d(8) << 8 | d(4)),
            6 => Some(0xFF00_0000 | v),
            8 => Some(v.rotate_right(8)),
            _ => None,
        };
    }
    let byte = |v: f64| (v.clamp(0.0, 255.0) + 0.5) as u32;
    if let Some((f, args)) = t.strip_suffix(')').and_then(|t| t.split_once('(')) {
        let partes: Vec<&str> = args.split(|c: char| c == ',' || c == '/' || c.is_whitespace()).filter(|p| !p.is_empty()).collect();
        if partes.len() < 3 {
            return None;
        }
        let alfa = partes.get(3).and_then(|p| medida(p, 1.0, 0.0)).unwrap_or(1.0);
        let a = byte(alfa * 255.0) << 24;
        if f.starts_with("rgb") {
            let c = |i: usize| medida(partes[i], 255.0, 0.0).map(byte);
            return Some(a | c(0)? << 16 | c(1)? << 8 | c(2)?);
        }
        if f.starts_with("hsl") {
            let h = Numeros::de(partes[0]).numero()?;
            let h = h / 360.0 - piso(h / 360.0);
            let s = medida(partes[1], 1.0, 0.0)?.clamp(0.0, 1.0);
            let l = medida(partes[2], 1.0, 0.0)?.clamp(0.0, 1.0);
            let amplitud = s * l.min(1.0 - l);
            let c = |n: f64| {
                let k = n + h * 12.0;
                let k = k - 12.0 * piso(k / 12.0);
                byte((l - amplitud * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)) * 255.0)
            };
            return Some(a | c(0.0) << 16 | c(8.0) << 8 | c(4.0));
        }
        return None;
    }
    if t.eq_ignore_ascii_case("transparent") {
        return Some(0);
    }
    NOMBRES.iter().find(|n| n.0.eq_ignore_ascii_case(t)).map(|n| 0xFF00_0000 | n.1)
}

fn transformacion(t: &str) -> Matriz {
    let mut acumulada = Matriz::IDENTIDAD;
    let mut resto = t;
    for _ in 0..64 {
        let Some((nombre, r)) = resto.split_once('(') else { break };
        let Some((args, r)) = r.split_once(')') else { break };
        resto = r;
        let mut n = Numeros::de(args);
        let mut v = [0.0; 6];
        let mut cuantos = 0;
        while cuantos < 6 {
            let Some(x) = n.numero() else { break };
            v[cuantos] = x;
            cuantos += 1;
        }
        let radianes = v[0] * PI / 180.0;
        let m = match nombre.trim_start_matches([' ', ',', '\t', '\r', '\n']).trim_end() {
            "matrix" if cuantos == 6 => Matriz::nueva(v[0], v[1], v[2], v[3], v[4], v[5]),
            "translate" => Matriz::traslacion(v[0], v[1]),
            "scale" => Matriz::escala(v[0], if cuantos > 1 { v[1] } else { v[0] }),
            "rotate" => {
                let (s, c) = (seno(radianes), coseno(radianes));
                Matriz::traslacion(-v[1], -v[2]).luego(&Matriz::nueva(c, s, -s, c, 0.0, 0.0)).luego(&Matriz::traslacion(v[1], v[2]))
            }
            "skewX" => Matriz::nueva(1.0, 0.0, seno(radianes) / coseno(radianes), 1.0, 0.0, 0.0),
            "skewY" => Matriz::nueva(1.0, seno(radianes) / coseno(radianes), 0.0, 1.0, 0.0, 0.0),
            _ => Matriz::IDENTIDAD,
        };
        acumulada = m.luego(&acumulada);
    }
    acumulada
}

/// Cómo cae un `viewBox` en un espacio de `ancho` × `alto`.
fn encuadre(caja: [f64; 4], ancho: f64, alto: f64, como: &str) -> Matriz {
    let [x, y, w, h] = caja;
    if !(w > 0.0 && h > 0.0) {
        return Matriz::IDENTIDAD;
    }
    let (mut ex, mut ey) = (ancho / w, alto / h);
    let como = como.trim();
    let (mut ax, mut ay) = (0.5, 0.5);
    if !como.starts_with("none") {
        let e = if como.ends_with("slice") { ex.max(ey) } else { ex.min(ey) };
        (ex, ey) = (e, e);
        for (clave, v) in [("Min", 0.0), ("Max", 1.0)] {
            if como.contains(&alloc::format!("x{}", clave)) {
                ax = v;
            }
            if como.contains(&alloc::format!("Y{}", clave)) {
                ay = v;
            }
        }
    }
    Matriz::nueva(ex, 0.0, 0.0, ey, (ancho - w * ex) * ax - x * ex, (alto - h * ey) * ay - y * ey)
}

// ---- Trazados ----

/// Un arco elíptico de SVG como curvas, desde (x0, y0).
#[allow(clippy::too_many_arguments)]
fn arco(c: &mut Camino, x0: f64, y0: f64, rx: f64, ry: f64, giro: f64, grande: bool, sentido: bool, x: f64, y: f64) {
    let (mut rx, mut ry) = (rx.max(-rx), ry.max(-ry));
    if rx < 1e-6 || ry < 1e-6 {
        c.linea(x, y);
        return;
    }
    let f = giro * PI / 180.0;
    let (s, k) = (seno(f), coseno(f));
    let (dx, dy) = ((x0 - x) / 2.0, (y0 - y) / 2.0);
    let (px, py) = (k * dx + s * dy, -s * dx + k * dy);
    let crece = px * px / (rx * rx) + py * py / (ry * ry);
    if crece > 1.0 {
        let e = raiz(crece);
        (rx, ry) = (rx * e, ry * e);
    }
    let den = rx * rx * py * py + ry * ry * px * px;
    if !(den > 0.0) {
        c.linea(x, y);
        return;
    }
    let mut q = raiz(((rx * rx * ry * ry - den) / den).max(0.0));
    if grande == sentido {
        q = -q;
    }
    let (cpx, cpy) = (q * rx * py / ry, -q * ry * px / rx);
    let (cx, cy) = (k * cpx - s * cpy + (x0 + x) / 2.0, s * cpx + k * cpy + (y0 + y) / 2.0);
    let desde = arcotangente2((py - cpy) / ry, (px - cpx) / rx);
    let mut giro_total = arcotangente2((-py - cpy) / ry, (-px - cpx) / rx) - desde;
    if sentido && giro_total < 0.0 {
        giro_total += 2.0 * PI;
    } else if !sentido && giro_total > 0.0 {
        giro_total -= 2.0 * PI;
    }
    let n = (((giro_total.max(-giro_total)) / (PI / 2.0)) as usize + 1).min(8);
    let paso = giro_total / n as f64;
    let t = 4.0 / 3.0 * seno(paso / 4.0) / coseno(paso / 4.0);
    let mut a = desde;
    let en = |u: f64, v: f64| (cx + rx * u * k - ry * v * s, cy + rx * u * s + ry * v * k);
    for _ in 0..n {
        let b = a + paso;
        let (sa, ca, sb, cb) = (seno(a), coseno(a), seno(b), coseno(b));
        let p1 = en(ca - t * sa, sa + t * ca);
        let p2 = en(cb + t * sb, sb - t * cb);
        let p3 = en(cb, sb);
        c.curva(p1.0, p1.1, p2.0, p2.1, p3.0, p3.1);
        a = b;
    }
}

/// El atributo `d` de un `path`; se dibuja hasta el primer error.
fn trazado(d: &str, c: &mut Camino) {
    let mut n = Numeros::de(d);
    let mut orden = 0u8;
    let (mut x, mut y) = (0.0, 0.0);
    let (mut inicio_x, mut inicio_y) = (0.0, 0.0);
    // El segundo control de la curva anterior y el control de la cuadrática.
    let (mut cubica, mut cuadratica): (Option<(f64, f64)>, Option<(f64, f64)>) = (None, None);
    while c.tramos().len() < MAX_TRAMOS {
        n.separar();
        let Some(&b) = n.b.get(n.i) else { break };
        if b.is_ascii_alphabetic() {
            orden = b;
            n.i += 1;
        } else if orden == b'M' {
            orden = b'L';
        } else if orden == b'm' {
            orden = b'l';
        } else if orden == 0 || orden.eq_ignore_ascii_case(&b'Z') {
            break;
        }
        let (bx, by) = if orden.is_ascii_lowercase() { (x, y) } else { (0.0, 0.0) };
        let (mut nueva_cubica, mut nueva_cuadratica) = (None, None);
        match orden.to_ascii_uppercase() {
            b'M' => {
                let Some([a, b]) = n.varios() else { break };
                (x, y) = (bx + a, by + b);
                (inicio_x, inicio_y) = (x, y);
                c.mover(x, y);
            }
            b'L' => {
                let Some([a, b]) = n.varios() else { break };
                (x, y) = (bx + a, by + b);
                c.linea(x, y);
            }
            b'H' => {
                let Some(a) = n.numero() else { break };
                x = bx + a;
                c.linea(x, y);
            }
            b'V' => {
                let Some(a) = n.numero() else { break };
                y = by + a;
                c.linea(x, y);
            }
            b'C' => {
                let Some([a, b, e, f, g, h]) = n.varios() else { break };
                c.curva(bx + a, by + b, bx + e, by + f, bx + g, by + h);
                nueva_cubica = Some((bx + e, by + f));
                (x, y) = (bx + g, by + h);
            }
            b'S' => {
                let Some([e, f, g, h]) = n.varios() else { break };
                let (a, b) = cubica.map_or((x, y), |(a, b)| (2.0 * x - a, 2.0 * y - b));
                c.curva(a, b, bx + e, by + f, bx + g, by + h);
                nueva_cubica = Some((bx + e, by + f));
                (x, y) = (bx + g, by + h);
            }
            q @ (b'Q' | b'T') => {
                let (qx, qy) = if q == b'Q' {
                    let Some([a, b]) = n.varios() else { break };
                    (bx + a, by + b)
                } else {
                    cuadratica.map_or((x, y), |(a, b)| (2.0 * x - a, 2.0 * y - b))
                };
                let Some([a, b]) = n.varios() else { break };
                let (fx, fy) = (bx + a, by + b);
                let t = 2.0 / 3.0;
                c.curva(x + t * (qx - x), y + t * (qy - y), fx + t * (qx - fx), fy + t * (qy - fy), fx, fy);
                nueva_cuadratica = Some((qx, qy));
                (x, y) = (fx, fy);
            }
            b'A' => {
                let Some([rx, ry, giro]) = n.varios() else { break };
                let (Some(grande), Some(sentido)) = (n.bandera(), n.bandera()) else { break };
                let Some([a, b]) = n.varios() else { break };
                arco(c, x, y, rx, ry, giro, grande, sentido, bx + a, by + b);
                (x, y) = (bx + a, by + b);
            }
            b'Z' => {
                c.cerrar();
                (x, y) = (inicio_x, inicio_y);
            }
            _ => break,
        }
        (cubica, cuadratica) = (nueva_cubica, nueva_cuadratica);
    }
}

// ---- Estilo ----

#[derive(Clone)]
enum Pintura {
    Nada,
    Color(u32),
    /// `currentColor`.
    Actual,
    /// Un degradado, y lo que se usa si no está.
    Degradado(String, u32),
}

#[derive(Clone)]
struct Estilo {
    relleno: Pintura,
    trazo: Pintura,
    pluma: Pluma,
    regla: Regla,
    opacidad_relleno: f64,
    opacidad_trazo: f64,
    opacidad: f64,
    color: u32,
    letra: f64,
    negrita: bool,
    cursiva: bool,
    /// Cuánto del ancho del texto queda antes de su punto.
    ancla: f64,
    visible: bool,
}

fn pintura(v: &str) -> Option<Pintura> {
    let v = v.trim();
    if v == "none" {
        return Some(Pintura::Nada);
    }
    if v.eq_ignore_ascii_case("currentColor") {
        return Some(Pintura::Actual);
    }
    if let Some(r) = v.strip_prefix("url(") {
        let (id, despues) = r.split_once(')')?;
        let id = id.trim_matches(['"', '\'', ' ']).strip_prefix('#')?;
        return Some(Pintura::Degradado(String::from(id), color(despues).unwrap_or(0)));
    }
    color(v).map(Pintura::Color)
}

fn fraccion(v: &str) -> Option<f64> {
    medida(v, 1.0, 1.0).map(|v| v.clamp(0.0, 1.0))
}

struct Dibujo<'a> {
    nodos: &'a [Nodo],
    ids: BTreeMap<&'a str, usize>,
    /// (selector, propiedad, valor) de los `<style>`.
    reglas: Vec<(String, String, String)>,
    ancho: usize,
    alto: usize,
    pixeles: Vec<u32>,
    elementos: usize,
    tramos: usize,
    pintados: usize,
}

fn declaraciones(t: &str) -> impl Iterator<Item = (&str, &str)> {
    t.split(';').filter_map(|d| d.split_once(':')).map(|(k, v)| (k.trim(), v.trim().trim_end_matches("!important").trim()))
}

impl<'a> Dibujo<'a> {
    fn hoja_de_estilo(&mut self, css: &str) {
        let mut limpio = String::new();
        let mut resto = css;
        while let Some(i) = resto.find("/*") {
            limpio.push_str(&resto[..i]);
            resto = resto[i + 2..].split_once("*/").map_or("", |p| p.1);
        }
        limpio.push_str(resto);
        for bloque in limpio.split('}') {
            let Some((selectores, cuerpo)) = bloque.split_once('{') else { continue };
            for s in selectores.split(',') {
                for (k, v) in declaraciones(cuerpo) {
                    if self.reglas.len() < 2000 {
                        self.reglas.push((String::from(s.trim()), String::from(k), String::from(v)));
                    }
                }
            }
        }
    }

    /// El valor de una propiedad en un nodo: `style`, luego las hojas, luego el atributo.
    fn propiedad<'s>(&'s self, n: &'s Nodo, clave: &str) -> Option<&'s str> {
        if let Some(v) = n.atributo("style").and_then(|s| declaraciones(s).filter(|d| d.0 == clave).last()) {
            return Some(v.1);
        }
        let mut mejor: Option<(u8, &str)> = None;
        for (s, k, v) in &self.reglas {
            if k != clave {
                continue;
            }
            let peso = if let Some(id) = s.strip_prefix('#') {
                (n.atributo("id") == Some(id)).then_some(3)
            } else if let Some(clase) = s.strip_prefix('.') {
                n.atributo("class").is_some_and(|c| c.split_whitespace().any(|c| c == clase)).then_some(2)
            } else {
                (*s == n.nombre || s == "*").then_some(1)
            };
            if let Some(p) = peso
                && mejor.is_none_or(|m| p >= m.0)
            {
                mejor = Some((p, v));
            }
        }
        mejor.map(|m| m.1).or_else(|| n.atributo(clave))
    }

    fn heredar(&self, n: &Nodo, de: &Estilo) -> Estilo {
        let mut e = de.clone();
        let p = |k: &str| self.propiedad(n, k).filter(|v| *v != "inherit");
        if let Some(v) = p("color").and_then(color) {
            e.color = v;
        }
        if let Some(v) = p("fill").and_then(pintura) {
            e.relleno = v;
        }
        if let Some(v) = p("stroke").and_then(pintura) {
            e.trazo = v;
        }
        if let Some(v) = p("font-size").and_then(|v| medida(v, de.letra, de.letra)) {
            e.letra = v.clamp(0.0, 10_000.0);
        }
        if let Some(v) = p("stroke-width").and_then(|v| medida(v, 100.0, e.letra)) {
            e.pluma.grosor = v.clamp(0.0, 100_000.0);
        }
        if let Some(v) = p("stroke-linecap") {
            e.pluma.extremo = match v {
                "round" => Extremo::Redondo,
                "square" => Extremo::Cuadrado,
                _ => Extremo::Romo,
            };
        }
        if let Some(v) = p("stroke-linejoin") {
            e.pluma.union = match v {
                "round" => Union::Redonda,
                "bevel" => Union::Bisel,
                _ => Union::Inglete,
            };
        }
        if let Some(v) = p("stroke-miterlimit").and_then(|v| Numeros::de(v).numero()) {
            e.pluma.limite_inglete = v.max(1.0);
        }
        if let Some(v) = p("stroke-dasharray") {
            let mut n = Numeros::de(v);
            e.pluma.guiones = core::iter::from_fn(|| n.numero()).take(64).collect();
            if e.pluma.guiones.iter().any(|&g| g < 0.0) || !(e.pluma.guiones.iter().sum::<f64>() > 0.01) {
                e.pluma.guiones = Vec::new();
            }
        }
        if let Some(v) = p("stroke-dashoffset").and_then(|v| Numeros::de(v).numero()) {
            e.pluma.fase = v;
        }
        if let Some(v) = p("fill-rule") {
            e.regla = if v == "evenodd" { Regla::ParImpar } else { Regla::Enrollado };
        }
        if let Some(v) = p("fill-opacity").and_then(fraccion) {
            e.opacidad_relleno = v;
        }
        if let Some(v) = p("stroke-opacity").and_then(fraccion) {
            e.opacidad_trazo = v;
        }
        if let Some(v) = p("opacity").and_then(fraccion) {
            e.opacidad *= v;
        }
        if let Some(v) = p("font-weight") {
            e.negrita = v.starts_with("bold") || v.parse::<u32>().is_ok_and(|v| v >= 600);
        }
        if let Some(v) = p("font-style") {
            e.cursiva = v != "normal";
        }
        if let Some(v) = p("text-anchor") {
            e.ancla = match v {
                "middle" => 0.5,
                "end" => 1.0,
                _ => 0.0,
            };
        }
        if let Some(v) = p("visibility") {
            e.visible = v == "visible";
        }
        e
    }

    /// Las paradas de un degradado, suyas o de aquel al que apunta, ya en 256 colores.
    fn paradas(&self, mut k: usize, opacidad: f64) -> Option<Vec<u32>> {
        for _ in 0..8 {
            let n = &self.nodos[k];
            let mut paradas: Vec<(f64, u32)> = Vec::new();
            let mut antes: f64 = 0.0;
            for &h in n.hijos.iter().take(256) {
                let s = &self.nodos[h];
                if s.nombre != "stop" {
                    continue;
                }
                let donde = s.atributo("offset").and_then(fraccion).unwrap_or(0.0).max(antes);
                antes = donde;
                let c = self.propiedad(s, "stop-color").and_then(color).unwrap_or(0xFF00_0000);
                let a = self.propiedad(s, "stop-opacity").and_then(fraccion).unwrap_or(1.0);
                let alfa = (f64::from(c >> 24) * a * opacidad + 0.5) as u32;
                paradas.push((donde, (c & 0x00FF_FFFF) | alfa.min(255) << 24));
            }
            if let (Some(&primera), Some(&ultima)) = (paradas.first(), paradas.last()) {
                return Some(
                    (0..256)
                        .map(|i| {
                            let t = f64::from(i) / 255.0;
                            let Some(j) = paradas.iter().position(|p| p.0 >= t) else { return ultima.1 };
                            if j == 0 {
                                return primera.1;
                            }
                            let (a, b) = (paradas[j - 1], paradas[j]);
                            let f = if b.0 > a.0 { (t - a.0) / (b.0 - a.0) } else { 1.0 };
                            [24, 16, 8, 0].iter().fold(0, |v, &d| {
                                let (x, y) = (f64::from(a.1 >> d & 255), f64::from(b.1 >> d & 255));
                                v | ((x + (y - x) * f + 0.5) as u32) << d
                            })
                        })
                        .collect(),
                );
            }
            k = self.referencia(n)?;
        }
        None
    }

    fn referencia(&self, n: &Nodo) -> Option<usize> {
        let h = n.atributo("href").or_else(|| n.atributo("xlink:href"))?;
        self.ids.get(h.trim().strip_prefix('#')?).copied()
    }

    /// El atributo de un degradado, suyo o heredado.
    fn del_degradado(&self, mut k: usize, clave: &str) -> Option<&'a str> {
        let nodos: &'a [Nodo] = self.nodos;
        for _ in 0..8 {
            if let Some(v) = nodos[k].atributo(clave) {
                return Some(v);
            }
            k = self.referencia(&nodos[k])?;
        }
        None
    }

    /// Pinta unos polígonos con un color o un degradado.
    fn rellenar(&mut self, p: &Poligonos, regla: Regla, mut tinta: impl FnMut(usize, usize) -> u32) {
        let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for &(x, y) in p.lista().iter().flatten() {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        if x0 > x1 {
            return;
        }
        let x0 = (x0 >> 8).clamp(0, self.ancho as i32) as usize;
        let y0 = (y0 >> 8).clamp(0, self.alto as i32) as usize;
        let x1 = ((x1 + 255) >> 8).clamp(0, self.ancho as i32) as usize;
        let y1 = ((y1 + 255) >> 8).clamp(0, self.alto as i32) as usize;
        let (w, h) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
        self.pintados = self.pintados.saturating_add(w * h);
        if w == 0 || h == 0 || self.pintados > MAX_PINTADOS {
            return;
        }
        let c = cobertura(p, regla, x0, y0, w, h);
        for (k, &c) in c.iter().enumerate() {
            if c != 0 {
                let (x, y) = (x0 + k % w, y0 + k / w);
                let d = &mut self.pixeles[y * self.ancho + x];
                *d = mezclar(*d, tinta(x, y), u32::from(c));
            }
        }
    }

    /// Pinta unos polígonos de una figura cuya caja es `caja`.
    #[allow(clippy::too_many_arguments)]
    fn pintar(&mut self, p: &Poligonos, regla: Regla, como: &Pintura, opacidad: f64, e: &Estilo, ctm: &Matriz, caja: [f64; 4]) {
        let con_opacidad = |c: u32| (c & 0x00FF_FFFF) | ((f64::from(c >> 24) * opacidad + 0.5) as u32).min(255) << 24;
        let solido = match como {
            Pintura::Nada => return,
            Pintura::Color(c) => *c,
            Pintura::Actual => e.color,
            Pintura::Degradado(id, reserva) => {
                let Some(&k) = self.ids.get(id.as_str()) else {
                    let c = con_opacidad(*reserva);
                    return self.rellenar(p, regla, |_, _| c);
                };
                let radial = self.nodos[k].nombre == "radialGradient";
                let Some(tabla) = self.paradas(k, opacidad) else { return };
                let en_caja = self.del_degradado(k, "gradientUnits") != Some("userSpaceOnUse");
                let mut m = self.del_degradado(k, "gradientTransform").map_or(Matriz::IDENTIDAD, transformacion);
                if en_caja {
                    let [x, y, w, h] = caja;
                    m = m.luego(&Matriz::nueva(w, 0.0, 0.0, h, x, y));
                }
                let Some(inversa) = m.luego(ctm).inversa() else { return };
                let (ancho, alto) = if en_caja { (1.0, 1.0) } else { (self.ancho as f64, self.alto as f64) };
                let de = |clave: &str, base: f64, falta: f64| {
                    self.del_degradado(k, clave).and_then(|v| medida(v, base, e.letra)).unwrap_or(falta)
                };
                let repetir = self.del_degradado(k, "spreadMethod").unwrap_or("pad");
                let (repite, refleja) = (repetir == "repeat", repetir == "reflect");
                let lineal = if radial {
                    None
                } else {
                    let (x1, y1) = (de("x1", ancho, 0.0), de("y1", alto, 0.0));
                    let (x2, y2) = (de("x2", ancho, ancho), de("y2", alto, 0.0));
                    Some((x1, y1, x2 - x1, y2 - y1))
                };
                let (cx, cy) = (de("cx", ancho, ancho / 2.0), de("cy", alto, alto / 2.0));
                let r = de("r", ancho, ancho / 2.0).max(1e-6);
                let (mut fx, mut fy) = (de("fx", ancho, cx), de("fy", alto, cy));
                // El foco, dentro del círculo.
                let lejos = raiz((fx - cx) * (fx - cx) + (fy - cy) * (fy - cy));
                if lejos > 0.99 * r {
                    (fx, fy) = (cx + (fx - cx) * 0.99 * r / lejos, cy + (fy - cy) * 0.99 * r / lejos);
                }
                return self.rellenar(p, regla, |x, y| {
                    let (u, v) = inversa.aplicar(x as f64 + 0.5, y as f64 + 0.5);
                    let t = match lineal {
                        Some((x1, y1, dx, dy)) => {
                            let largo = dx * dx + dy * dy;
                            if largo > 0.0 { ((u - x1) * dx + (v - y1) * dy) / largo } else { 1.0 }
                        }
                        None => {
                            let (qx, qy, ex, ey) = (u - fx, v - fy, cx - fx, cy - fy);
                            let a = ex * ex + ey * ey - r * r;
                            let b = qx * ex + qy * ey;
                            (b - raiz((b * b - a * (qx * qx + qy * qy)).max(0.0))) / a
                        }
                    };
                    let t = if repite {
                        t - piso(t)
                    } else if refleja {
                        let t = t - 2.0 * piso(t / 2.0);
                        if t > 1.0 { 2.0 - t } else { t }
                    } else {
                        t
                    };
                    tabla[(t.clamp(0.0, 1.0) * 255.0) as usize]
                });
            }
        };
        let c = con_opacidad(solido);
        self.rellenar(p, regla, |_, _| c);
    }

    fn figura(&mut self, camino: &Camino, e: &Estilo, ctm: &Matriz) {
        self.tramos = self.tramos.saturating_add(camino.tramos().len());
        if !e.visible || camino.vacio() || self.tramos > MAX_TRAMOS {
            return;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        if matches!(e.relleno, Pintura::Degradado(..)) || matches!(e.trazo, Pintura::Degradado(..)) {
            for (q, _) in camino.quebradas(&Matriz::IDENTIDAD) {
                for (x, y) in q {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                }
            }
        }
        let caja = [x0, y0, x1 - x0, y1 - y0];
        if !matches!(e.relleno, Pintura::Nada) {
            let p = camino.poligonos(ctm);
            self.pintar(&p, e.regla, &e.relleno, e.opacidad * e.opacidad_relleno, e, ctm, caja);
        }
        if !matches!(e.trazo, Pintura::Nada) && e.pluma.grosor > 0.0 {
            let p = trazar(camino, ctm, &e.pluma);
            self.pintar(&p, Regla::Enrollado, &e.trazo, e.opacidad * e.opacidad_trazo, e, ctm, caja);
        }
    }

    /// El texto de un `text` o `tspan`; `pluma` es dónde va.
    fn texto(&mut self, k: usize, e: &Estilo, ctm: &Matriz, pluma: &mut (f64, f64), hondura: usize) {
        let nodos: &'a [Nodo] = self.nodos;
        let n = &nodos[k];
        let primero = |clave: &str| n.atributo(clave).and_then(|v| Numeros::de(v).numero());
        if let Some(x) = primero("x") {
            pluma.0 = x;
        }
        if let Some(y) = primero("y") {
            pluma.1 = y;
        }
        pluma.0 += primero("dx").unwrap_or(0.0);
        pluma.1 += primero("dy").unwrap_or(0.0);
        for &h in &n.hijos {
            let h_nodo = &nodos[h];
            if self.elementos >= MAX_ELEMENTOS || hondura >= MAX_HONDURA {
                return;
            }
            self.elementos += 1;
            if h_nodo.nombre == "tspan" || h_nodo.nombre == "a" {
                let e = self.heredar(h_nodo, e);
                self.texto(h, &e, ctm, pluma, hondura + 1);
            } else if h_nodo.nombre.is_empty() {
                let limpio = h_nodo.texto.split_whitespace().collect::<Vec<_>>().join(" ");
                let avance = 0.6 * e.letra;
                let largo = limpio.chars().take(1000).count() as f64 * avance;
                let mut x = pluma.0 - largo * e.ancla;
                let estilo = EstiloDeLetra { fija: true, serifa: false, negrita: e.negrita, cursiva: e.cursiva };
                let mut camino = Camino::default();
                for c in limpio.chars().take(1000) {
                    let m = Matriz::nueva(e.letra, 0.0, 0.0, -e.letra, x, pluma.1);
                    del_sistema(c, 0.6, estilo, &m, &mut camino);
                    x += avance;
                }
                let mut e = e.clone();
                // Los trozos de cada letra se pisan: se suman.
                e.regla = Regla::Enrollado;
                self.figura(&camino, &e, ctm);
                pluma.0 += largo * (1.0 - e.ancla);
            }
        }
    }

    fn dibujar(&mut self, k: usize, padre: &Estilo, ctm: &Matriz, hondura: usize, por_uso: bool) {
        let nodos: &'a [Nodo] = self.nodos;
        let n = &nodos[k];
        self.elementos += 1;
        if self.elementos > MAX_ELEMENTOS || self.tramos > MAX_TRAMOS || hondura > MAX_HONDURA || n.nombre.is_empty() {
            return;
        }
        if self.propiedad(n, "display") == Some("none") {
            return;
        }
        let e = self.heredar(n, padre);
        let ctm = n.atributo("transform").map_or(*ctm, |t| transformacion(t).luego(ctm));
        let (ancho, alto) = (self.ancho as f64, self.alto as f64);
        let de = |clave: &str, base: f64| n.atributo(clave).and_then(|v| medida(v, base, e.letra)).unwrap_or(0.0);
        let mut c = Camino::default();
        match n.nombre.as_str() {
            "g" | "a" => {
                for &h in &n.hijos {
                    self.dibujar(h, &e, &ctm, hondura + 1, false);
                }
            }
            "switch" => {
                if let Some(&h) = n.hijos.iter().find(|&&h| !nodos[h].nombre.is_empty() && nodos[h].atributo("requiredExtensions").is_none()) {
                    self.dibujar(h, &e, &ctm, hondura + 1, false);
                }
            }
            "svg" | "symbol" if n.nombre == "svg" || por_uso => {
                let ctm = Matriz::traslacion(de("x", ancho), de("y", alto)).luego(&ctm);
                let caja = n.atributo("viewBox").and_then(|v| Numeros::de(v).varios::<4>());
                let ctm = match caja {
                    Some(caja) => {
                        let w = n.atributo("width").and_then(|v| medida(v, ancho, e.letra)).unwrap_or(caja[2]);
                        let h = n.atributo("height").and_then(|v| medida(v, alto, e.letra)).unwrap_or(caja[3]);
                        encuadre(caja, w, h, n.atributo("preserveAspectRatio").unwrap_or("")).luego(&ctm)
                    }
                    None => ctm,
                };
                for &h in &n.hijos {
                    self.dibujar(h, &e, &ctm, hondura + 1, false);
                }
            }
            "use" => {
                if let Some(h) = self.referencia(n) {
                    let ctm = Matriz::traslacion(de("x", ancho), de("y", alto)).luego(&ctm);
                    self.dibujar(h, &e, &ctm, hondura + 1, true);
                }
            }
            "rect" => {
                let (x, y) = (de("x", ancho), de("y", alto));
                let (w, h) = (de("width", ancho), de("height", alto));
                let radio = |clave: &str, base: f64| n.atributo(clave).and_then(|v| medida(v, base, e.letra));
                let (rx, ry) = (radio("rx", ancho), radio("ry", alto));
                let rx2 = rx.or(ry).unwrap_or(0.0).min(w / 2.0).max(0.0);
                let ry2 = ry.or(rx).unwrap_or(0.0).min(h / 2.0).max(0.0);
                if w > 0.0 && h > 0.0 {
                    if rx2 > 0.0 && ry2 > 0.0 {
                        c.mover(x + rx2, y);
                        c.linea(x + w - rx2, y);
                        arco(&mut c, x + w - rx2, y, rx2, ry2, 0.0, false, true, x + w, y + ry2);
                        c.linea(x + w, y + h - ry2);
                        arco(&mut c, x + w, y + h - ry2, rx2, ry2, 0.0, false, true, x + w - rx2, y + h);
                        c.linea(x + rx2, y + h);
                        arco(&mut c, x + rx2, y + h, rx2, ry2, 0.0, false, true, x, y + h - ry2);
                        c.linea(x, y + ry2);
                        arco(&mut c, x, y + ry2, rx2, ry2, 0.0, false, true, x + rx2, y);
                        c.cerrar();
                    } else {
                        c.rectangulo(x, y, w, h);
                    }
                    self.figura(&c, &e, &ctm);
                }
            }
            "circle" | "ellipse" => {
                let (x, y) = (de("cx", ancho), de("cy", alto));
                let (rx, ry) = if n.nombre == "circle" {
                    (de("r", ancho), de("r", ancho))
                } else {
                    (de("rx", ancho), de("ry", alto))
                };
                if rx > 0.0 && ry > 0.0 {
                    c.mover(x + rx, y);
                    arco(&mut c, x + rx, y, rx, ry, 0.0, false, true, x - rx, y);
                    arco(&mut c, x - rx, y, rx, ry, 0.0, false, true, x + rx, y);
                    c.cerrar();
                    self.figura(&c, &e, &ctm);
                }
            }
            "line" => {
                c.mover(de("x1", ancho), de("y1", alto));
                c.linea(de("x2", ancho), de("y2", alto));
                let mut e = e.clone();
                e.relleno = Pintura::Nada;
                self.figura(&c, &e, &ctm);
            }
            "polyline" | "polygon" => {
                let mut p = Numeros::de(n.atributo("points").unwrap_or(""));
                while let Some([x, y]) = p.varios() {
                    if c.tramos().len() >= MAX_TRAMOS {
                        break;
                    }
                    c.linea(x, y);
                }
                if n.nombre == "polygon" {
                    c.cerrar();
                }
                self.figura(&c, &e, &ctm);
            }
            "path" => {
                trazado(n.atributo("d").unwrap_or(""), &mut c);
                self.figura(&c, &e, &ctm);
            }
            "text" => {
                let mut pluma = (0.0, 0.0);
                self.texto(k, &e, &ctm, &mut pluma, hondura);
            }
            // Las definiciones y lo que no se sabe dibujar.
            _ => {}
        }
    }
}

/// Dibuja un SVG; con `pedido`, en esas medidas.
pub(super) fn abrir(datos: &[u8], pedido: Option<(u32, u32)>) -> Result<Imagenes, String> {
    if datos.len() > MAX_BYTES {
        return Err(String::from("SVG demasiado grande"));
    }
    let texto = String::from_utf8_lossy(datos);
    let nodos = leer_xml(&texto);
    let raiz_svg = nodos[0]
        .hijos
        .iter()
        .copied()
        .find(|&k| nodos[k].nombre == "svg")
        .ok_or_else(|| String::from("SVG sin elemento svg"))?;
    let n = &nodos[raiz_svg];
    let caja = n.atributo("viewBox").and_then(|v| Numeros::de(v).varios::<4>()).filter(|c| c[2] > 0.0 && c[3] > 0.0);
    let propia = |clave: &str, i: usize, falta: f64| {
        let base = caja.map_or(falta, |c| c[i]);
        n.atributo(clave).and_then(|v| medida(v, base, 16.0)).filter(|&v| v > 0.0).unwrap_or(base)
    };
    let (mut w, mut h) = (propia("width", 2, 300.0), propia("height", 3, 150.0));
    let caja = caja.unwrap_or([0.0, 0.0, w, h]);
    let como = n.atributo("preserveAspectRatio").unwrap_or("");
    let (ancho, alto, ctm) = match pedido {
        Some((aw, ah)) => (aw, ah, encuadre(caja, f64::from(aw), f64::from(ah), "")),
        None => {
            let grande = w.max(h);
            if grande > MAX_LADO_SVG {
                (w, h) = (w * MAX_LADO_SVG / grande, h * MAX_LADO_SVG / grande);
            }
            let (aw, ah) = (((w + 0.999) as u32).max(1), ((h + 0.999) as u32).max(1));
            (aw, ah, encuadre(caja, w, h, como))
        }
    };
    let pixeles = lienzo(medidas(ancho, alto)?)?;
    let mut d = Dibujo {
        nodos: &nodos,
        ids: BTreeMap::new(),
        reglas: Vec::new(),
        ancho: ancho as usize,
        alto: alto as usize,
        pixeles,
        elementos: 0,
        tramos: 0,
        pintados: 0,
    };
    for (k, n) in nodos.iter().enumerate() {
        if let Some(id) = n.atributo("id") {
            d.ids.entry(id).or_insert(k);
        }
        if n.nombre == "style" {
            for &h in &n.hijos {
                d.hoja_de_estilo(&nodos[h].texto);
            }
        }
    }
    let inicial = Estilo {
        relleno: Pintura::Color(0xFF00_0000),
        trazo: Pintura::Nada,
        pluma: Pluma::default(),
        regla: Regla::Enrollado,
        opacidad_relleno: 1.0,
        opacidad_trazo: 1.0,
        opacidad: 1.0,
        color: 0xFF00_0000,
        letra: 16.0,
        negrita: false,
        cursiva: false,
        ancla: 0.0,
        visible: true,
    };
    let e = d.heredar(n, &inicial);
    for &h in &n.hijos {
        d.dibujar(h, &e, &ctm, 1, false);
    }
    Ok(Imagenes::quieta(ancho, alto, d.pixeles))
}
