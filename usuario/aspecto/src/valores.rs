//! Cómo se escribe cada valor. Todo lo que no se entiende dice qué se esperaba
//! y todo número se acota.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dibujo::degradados::Tipo;
use dibujo::entero::de_grados;
use dibujo::filtros::Filtro;
use dibujo::formas::Trazo;

fn esperaba(que: &str, v: &str) -> String {
    format!("se esperaba {que}, no «{v}»")
}

/// Un número con decimales, en centésimas.
pub fn centesimas(v: &str) -> Result<i64, String> {
    let mal = || esperaba("un número", v);
    let t = v.trim();
    let (signo, t) = match t.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, t),
    };
    let (entera, decimal) = t.split_once('.').unwrap_or((t, ""));
    if entera.len() + decimal.len() == 0 || !entera.bytes().chain(decimal.bytes()).all(|b| b.is_ascii_digit()) {
        return Err(mal());
    }
    let n: i64 = if entera.is_empty() { 0 } else { entera.parse().map_err(|_| mal())? };
    let mut d = decimal.bytes().take(2).fold(0i64, |a, b| a * 10 + i64::from(b - b'0'));
    if decimal.len() == 1 {
        d *= 10;
    }
    Ok(signo * (n.min(10_000_000) * 100 + d))
}

/// Un número entero (con `px`, `%` o `ms` si se quiere) entre `minimo` y `maximo`.
pub fn numero(v: &str, minimo: i32, maximo: i32) -> Result<i32, String> {
    let t = v.trim();
    let t = t.strip_suffix("px").or_else(|| t.strip_suffix('%')).or_else(|| t.strip_suffix("ms")).unwrap_or(t);
    Ok((centesimas(t)? / 100).clamp(i64::from(minimo), i64::from(maximo)) as i32)
}

pub fn si(v: &str) -> Result<bool, String> {
    match v.trim() {
        "si" | "sí" | "true" | "1" => Ok(true),
        "no" | "false" | "0" => Ok(false),
        _ => Err(esperaba("si o no", v)),
    }
}

/// `#RRGGBB` o `#RRGGBBAA`, a ARGB.
pub fn color(v: &str) -> Result<u32, String> {
    let mal = || esperaba("un color #RRGGBB o #RRGGBBAA", v);
    let h = v.trim().strip_prefix('#').ok_or_else(mal)?;
    if !matches!(h.len(), 6 | 8) || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(mal());
    }
    let n = u32::from_str_radix(h, 16).map_err(|_| mal())?;
    Ok(if h.len() == 6 { 0xff00_0000 | n } else { n.rotate_right(8) })
}

fn cuatro(v: &str, maximo: i32) -> Result<([i32; 4], usize), String> {
    let mut n = [0; 4];
    let mut cuantos = 0;
    for p in v.split_whitespace() {
        if cuantos == 4 {
            return Err(esperaba("de uno a cuatro números", v));
        }
        n[cuantos] = numero(p, 0, maximo)?;
        cuantos += 1;
    }
    if cuantos == 0 {
        return Err(esperaba("de uno a cuatro números", v));
    }
    Ok((n, cuantos))
}

/// `8`, `8 12` (vertical horizontal) o `8 12 8 12` (arriba derecha abajo
/// izquierda). Con tres: arriba, lados, abajo.
pub fn medidas(v: &str) -> Result<[i32; 4], String> {
    let (n, cuantos) = cuatro(v, 4096)?;
    Ok(match cuantos {
        1 => [n[0]; 4],
        2 => [n[0], n[1], n[0], n[1]],
        3 => [n[0], n[1], n[2], n[1]],
        _ => n,
    })
}

/// Como las medidas, por esquinas: arriba izquierda, arriba derecha, abajo
/// derecha y abajo izquierda.
pub fn radios(v: &str) -> Result<[i32; 4], String> {
    medidas(v)
}

pub fn trazo(v: &str) -> Result<Trazo, String> {
    match v.trim() {
        "solido" => Ok(Trazo::Solido),
        "rayas" => Ok(Trazo::Rayas),
        "puntos" => Ok(Trazo::Puntos),
        "doble" => Ok(Trazo::Doble),
        _ => Err(esperaba("solido, rayas, puntos o doble", v)),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Alinear {
    #[default]
    Izquierda,
    Centro,
    Derecha,
}

pub fn alinear(v: &str) -> Result<Alinear, String> {
    match v.trim() {
        "izquierda" => Ok(Alinear::Izquierda),
        "centro" => Ok(Alinear::Centro),
        "derecha" => Ok(Alinear::Derecha),
        _ => Err(esperaba("izquierda, centro o derecha", v)),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Adorno {
    #[default]
    Nada,
    Subrayado,
    Tachado,
}

pub fn adorno(v: &str) -> Result<Adorno, String> {
    match v.trim() {
        "nada" => Ok(Adorno::Nada),
        "subrayado" => Ok(Adorno::Subrayado),
        "tachado" => Ok(Adorno::Tachado),
        _ => Err(esperaba("nada, subrayado o tachado", v)),
    }
}

/// Un número de 1 a 1000 o su nombre.
pub fn peso(v: &str) -> Result<u16, String> {
    Ok(match v.trim() {
        "fina" => 100,
        "extraligera" => 200,
        "ligera" => 300,
        "normal" => 400,
        "media" => 500,
        "seminegrita" => 600,
        "negrita" => 700,
        "extranegrita" => 800,
        "negra" => 900,
        t => numero(t, 1, 1000).map_err(|_| esperaba("un peso de 100 a 900, normal o negrita", v))? as u16,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SombraEscrita {
    pub x: i32,
    pub y: i32,
    pub desenfoque: i32,
    pub extension: i32,
    pub color: u32,
    /// Exponente de la caída, en centésimas.
    pub potencia: u32,
}

/// `X Y DESENFOQUE EXTENSION #color [POTENCIA]`, varias separadas por `;`, o
/// `nada`. La extensión se puede omitir.
pub fn sombras(v: &str) -> Result<Vec<SombraEscrita>, String> {
    let mut lista = Vec::new();
    if v.trim() == "nada" {
        return Ok(lista);
    }
    let mal = || esperaba("X Y DESENFOQUE EXTENSION #color, o nada", v);
    for una in v.split(';').map(str::trim).filter(|s| !s.is_empty()).take(4) {
        let mut n = [0; 4];
        let (mut cuantos, mut tinta, mut potencia) = (0, None, 100);
        for p in una.split_whitespace() {
            if p.starts_with('#') {
                tinta = Some(color(p)?);
            } else if tinta.is_some() {
                potencia = centesimas(p)?.clamp(10, 1000) as u32;
            } else if cuantos < 4 {
                n[cuantos] = numero(p, -128, 128)?;
                cuantos += 1;
            } else {
                return Err(mal());
            }
        }
        let Some(color) = tinta else { return Err(mal()) };
        if cuantos < 2 {
            return Err(mal());
        }
        lista.push(SombraEscrita { x: n[0], y: n[1], desenfoque: n[2].max(0), extension: n[3], color, potencia });
    }
    Ok(lista)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modo {
    Cubrir,
    Contener,
    Estirar,
    Repetir,
    Centrar,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinturaEscrita {
    Nada,
    Color(u32),
    /// Paradas: (posición de 0 a 65536, color).
    Degradado(Tipo, Vec<(u32, u32)>),
    Imagen(String, Modo),
}

/// Parte `v` por las comas.
fn partes(v: &str) -> impl Iterator<Item = &str> {
    v.split(',').map(str::trim)
}

fn paradas(v: &str, lista: &[&str]) -> Result<Vec<(u32, u32)>, String> {
    let mut sueltas: Vec<(Option<u32>, u32)> = Vec::new();
    for p in lista.iter().take(16) {
        let mut trozos = p.split_whitespace();
        let tinta = match trozos.next() {
            Some("nada") => 0,
            Some(c) => color(c)?,
            None => return Err(esperaba("un color en el degradado", v)),
        };
        let pos = match trozos.next() {
            Some(t) => Some((numero(t, 0, 100)? as u32) * 65536 / 100),
            None => None,
        };
        sueltas.push((pos, tinta));
    }
    if sueltas.len() < 2 {
        return Err(esperaba("dos colores o más en el degradado", v));
    }
    let n = sueltas.len();
    sueltas[0].0.get_or_insert(0);
    sueltas[n - 1].0.get_or_insert(65536);
    // Las que no dicen dónde van se reparten entre las que sí.
    let mut lista: Vec<(u32, u32)> = Vec::with_capacity(n);
    let (mut i, mut antes) = (0, 0);
    while i < n {
        match sueltas[i].0 {
            Some(p) => {
                antes = p.max(antes);
                lista.push((antes, sueltas[i].1));
                i += 1;
            }
            None => {
                let mut j = i;
                while sueltas[j].0.is_none() {
                    j += 1;
                }
                let fin = sueltas[j].0.unwrap_or(65536).max(antes);
                let tramos = (j - i + 1) as u32;
                for (k, s) in sueltas[i..j].iter().enumerate() {
                    lista.push((antes + (fin - antes) * (k as u32 + 1) / tramos, s.1));
                }
                i = j;
            }
        }
    }
    Ok(lista)
}

/// `X% Y%`, en milésimas.
fn centro(v: &str) -> Result<(i32, i32), String> {
    let mut t = v.split_whitespace();
    match (t.next(), t.next()) {
        (Some(x), Some(y)) => Ok((numero(x, -100, 200)? * 10, numero(y, -100, 200)? * 10)),
        _ => Err(esperaba("el centro como X% Y%", v)),
    }
}

fn angulo(v: &str) -> Result<i32, String> {
    let t = v.trim();
    Ok(de_grados(centesimas(t.strip_suffix("deg").unwrap_or(t))?))
}

/// `nada`, un color, `lineal(…)`, `radial(…)`, `conico(…)` o `imagen(…)`.
pub fn pintura(v: &str) -> Result<PinturaEscrita, String> {
    let t = v.trim();
    if t == "nada" {
        return Ok(PinturaEscrita::Nada);
    }
    if t.starts_with('#') {
        return color(t).map(PinturaEscrita::Color);
    }
    let mal = || esperaba("nada, #color, lineal(…), radial(…), conico(…) o imagen(…)", v);
    let (nombre, resto) = t.split_once('(').ok_or_else(mal)?;
    let dentro = resto.strip_suffix(')').ok_or_else(mal)?.trim();
    if nombre.trim() == "imagen" {
        let (ruta, modo) = match dentro.rsplit_once(',') {
            Some((r, m)) => match m.trim() {
                "cubrir" => (r, Modo::Cubrir),
                "contener" => (r, Modo::Contener),
                "estirar" => (r, Modo::Estirar),
                "repetir" => (r, Modo::Repetir),
                "centrar" => (r, Modo::Centrar),
                _ => return Err(esperaba("cubrir, contener, estirar, repetir o centrar", v)),
            },
            None => (dentro, Modo::Cubrir),
        };
        if ruta.trim().is_empty() {
            return Err(esperaba("la ruta de la imagen", v));
        }
        return Ok(PinturaEscrita::Imagen(ruta.trim().to_string(), modo));
    }
    let lista: Vec<&str> = partes(dentro).collect();
    // Lo primero puede ser el ángulo o el centro.
    let primero = lista.first().copied().unwrap_or("");
    let con_argumento = !primero.starts_with('#') && !primero.starts_with("nada");
    let colores = &lista[usize::from(con_argumento)..];
    let tipo = match nombre.trim() {
        "lineal" => Tipo::Lineal { angulo: if con_argumento { angulo(primero)? } else { de_grados(18_000) } },
        "radial" => {
            let (x, y) = if con_argumento { centro(primero)? } else { (500, 500) };
            Tipo::Radial { x, y }
        }
        "conico" => {
            let (mut a, mut c) = (0, (500, 500));
            if con_argumento {
                let (primero, resto) = primero.split_once(char::is_whitespace).unwrap_or((primero, ""));
                a = angulo(primero)?;
                if !resto.trim().is_empty() {
                    c = centro(resto)?;
                }
            }
            Tipo::Conico { angulo: a, x: c.0, y: c.1 }
        }
        _ => return Err(mal()),
    };
    Ok(PinturaEscrita::Degradado(tipo, paradas(v, colores)?))
}

/// Filtros de color seguidos, separados por `;`, o `nada`: `brillo 120`,
/// `contraste 90`, `saturacion 150`, `gris 100`, `inversion 100`, `sepia 60`,
/// `tono GRADOS`, `tinte #color 50` y `matriz` con sus doce números.
pub fn filtro(v: &str) -> Result<Option<Filtro>, String> {
    if v.trim() == "nada" {
        return Ok(None);
    }
    let mut suma: Option<Filtro> = None;
    for uno in v.split(';').map(str::trim).filter(|u| !u.is_empty()).take(16) {
        let (nombre, resto) = uno.split_once(char::is_whitespace).unwrap_or((uno, ""));
        let resto = resto.trim();
        let pct = |fabrica: i32| if resto.is_empty() { Ok(fabrica) } else { numero(resto, 0, 1000) };
        let f = match nombre {
            "brillo" => Filtro::brillo(pct(100)?),
            "contraste" => Filtro::contraste(pct(100)?),
            "saturacion" => Filtro::saturacion(pct(100)?),
            "gris" => Filtro::gris(pct(100)?),
            "inversion" => Filtro::inversion(pct(100)?),
            "sepia" => Filtro::sepia(pct(100)?),
            "tono" => Filtro::tono(angulo(resto)?),
            "tinte" => {
                let (c, p) = resto.split_once(char::is_whitespace).unwrap_or((resto, "100"));
                Filtro::tinte(color(c)?, numero(p, 0, 100)?)
            }
            "matriz" => {
                let mut m = [[0; 4]; 3];
                let mut n = 0;
                for t in resto.split(|c: char| c == ',' || c.is_whitespace()).filter(|t| !t.is_empty()) {
                    if n == 12 {
                        return Err(esperaba("doce números en la matriz", v));
                    }
                    // Los tres primeros de cada fila, factores; el cuarto, niveles que se suman.
                    let c = centesimas(t)?.clamp(-100_000, 100_000) as i32;
                    m[n / 4][n % 4] = if n % 4 == 3 { c / 100 } else { c * 10 };
                    n += 1;
                }
                if n != 12 {
                    return Err(esperaba("doce números en la matriz", v));
                }
                Filtro::matriz(m)
            }
            _ => return Err(esperaba("brillo, contraste, saturacion, gris, inversion, sepia, tono, tinte o matriz", uno)),
        };
        suma = Some(suma.map_or(f, |s| s.y(&f)));
    }
    Ok(suma)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimacionEscrita<'a> {
    pub nombre: &'a str,
    pub ms: u32,
    pub curva: &'a str,
    /// 0 = sin fin.
    pub repeticiones: u32,
}

/// Milisegundos: `300`, `300ms` o `1.5s`.
pub fn duracion(v: &str) -> Result<u32, String> {
    let t = v.trim();
    let n = match t.strip_suffix("ms") {
        Some(n) => centesimas(n)? / 100,
        None => match t.strip_suffix('s') {
            Some(n) => centesimas(n)? * 10,
            None => centesimas(t)? / 100,
        },
    };
    Ok(n.clamp(0, 600_000) as u32)
}

/// `NOMBRE DURACION CURVA REPETICIONES` o `nada`; la curva y las veces se
/// pueden omitir (`lineal`, una vez). `siempre` repite sin fin.
pub fn animacion(v: &str) -> Result<Option<AnimacionEscrita<'_>>, String> {
    let mut t = v.split_whitespace();
    let Some(nombre) = t.next() else { return Err(esperaba("NOMBRE DURACION CURVA VECES, o nada", v)) };
    if nombre == "nada" {
        return Ok(None);
    }
    let ms = duracion(t.next().ok_or_else(|| esperaba("la duración de la animación", v))?)?;
    let curva = t.next().unwrap_or("lineal");
    let repeticiones = match t.next() {
        None => 1,
        Some("siempre" | "infinito") => 0,
        Some(n) => numero(n, 1, 1_000_000)? as u32,
    };
    Ok(Some(AnimacionEscrita { nombre, ms: ms.max(1), curva, repeticiones }))
}
