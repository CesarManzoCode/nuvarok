//! Los tipos de valor: cómo se escribe cada uno y su forma canónica. Donde la
//! comprobación fina es de quien usa el valor (pinturas, sombras, curvas), aquí
//! se comprueba la forma general.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug)]
pub enum Tipo {
    SiNo,
    Entero(i64, i64),
    /// Con hasta tres decimales, entre esos dos enteros.
    Decimal(i64, i64),
    Color,
    /// `nada`, un color, un degradado o una imagen.
    Pintura,
    /// De 1 a 4 enteros: arriba, derecha, abajo, izquierda.
    Medidas,
    /// `X Y DESENFOQUE EXTENSION #color`, varias con `;`, o `nada`.
    Sombra,
    /// El nombre de una curva.
    Curva,
    /// `NOMBRE DURACION CURVA REPETICIONES`, o `nada`.
    Animacion,
    /// Familias de letra separadas por comas, en orden de preferencia.
    Letra,
    Ruta,
    /// Textos separados por comas; puede quedar vacía.
    Textos,
    /// Lo que hace un atajo o un clic; las formas las declara cada tema.
    Accion,
    Opcion(&'static [&'static str]),
    /// Nombres separados por comas; con opciones, solo esos. Puede quedar vacía.
    Lista(&'static [&'static str]),
    /// El nombre de una distribución de teclado.
    Distribucion,
    /// Varias, separadas por comas; puede quedar vacía.
    Distribuciones,
    /// `tecla=papel` separados por comas.
    Reasignaciones,
    /// `tecla=acción` separadas por comas.
    Especiales,
    NombreMaquina,
    /// Nombre de una cuenta, o vacío.
    Persona,
    Texto,
    Modo,
    Direccion,
    /// Dirección IPv4, o vacío.
    Ip,
    Ips,
    Servidores,
    Zona,
    /// La palabra que deja elegir al sistema, o el nombre de un monitor o de un aparato.
    Elegido(&'static str),
    /// La lista de `entorno::pantallas`.
    Monitores,
    /// Lo de `entorno::grafica`: el ventilador, el límite de consumo y los
    /// topes de un reloj.
    Ventilador,
    Potencia,
    Tramo,
}

impl Tipo {
    pub fn descripcion(&self) -> String {
        let s = match self {
            Tipo::SiNo => "`si` o `no`",
            Tipo::Entero(a, b) => return format!("entero de {} a {}", a, b),
            Tipo::Decimal(a, b) => return format!("número de {} a {}, con hasta tres decimales (`1.5`)", a, b),
            Tipo::Color => "color `#RRGGBB`, o `#RRGGBBAA` con transparencia (AA: 00 invisible, ff opaco)",
            Tipo::Pintura => {
                "`nada`, un color `#RRGGBB[AA]`, `lineal(ANGULO, #a, #b 30%, …)`, `radial(…)`, `conico(ANGULO, …)` o `imagen(RUTA, cubrir|contener|estirar|repetir|centrar)`"
            }
            Tipo::Medidas => "`8` (los cuatro lados), `8 12` (vertical horizontal) o `8 12 8 12` (arriba derecha abajo izquierda)",
            Tipo::Sombra => "`X Y DESENFOQUE EXTENSION #color`, varias separadas por `;`, o `nada`",
            Tipo::Curva => "`lineal`, `suave`, `entrar`, `salir`, `entrar_y_salir`, `resorte` o el nombre de una `[curva.NOMBRE]`",
            Tipo::Animacion => "`NOMBRE DURACION CURVA REPETICIONES` (`aparecer 200 suave 1`; repeticiones puede ser `infinito`), o `nada`",
            Tipo::Letra => "familias de letra separadas por comas, en orden de preferencia (`puntos` siempre está)",
            Tipo::Ruta => "una ruta (puede quedar vacía)",
            Tipo::Textos => "textos separados por comas (puede quedar vacía)",
            Tipo::Accion => {
                return format!(
                    "una acción: {} (puede quedar vacía)",
                    super::acciones().map(|a| a.0).collect::<Vec<_>>().join(", ")
                );
            }
            Tipo::Opcion(o) => return format!("una de: {}", o.join(", ")),
            Tipo::Lista([]) => "nombres de programas separados por comas (puede quedar vacía)",
            Tipo::Lista(o) => return format!("lista separada por comas, en el orden en que se muestran, de: {} (puede quedar vacía)", o.join(", ")),
            Tipo::Distribucion => "el nombre de una distribución (la orden `teclado lista` las da todas)",
            Tipo::Distribuciones => "nombres de distribuciones separados por comas (puede quedar vacía)",
            Tipo::Reasignaciones => "cambios `tecla=papel` separados por comas: el papel es otra tecla, `altgr`, `nivel5`, `componer` o `nada` (puede quedar vacía)",
            Tipo::Especiales => return format!(
                "cambios `tecla=acción` separados por comas (puede quedar vacía). Teclas: {}. Acciones: nada, volumen_mas, volumen_menos, silencio, microfono, brillo_mas, brillo_menos, avion, suspender, apagar, lanzador, `abrir PROGRAMA`",
                teclado::especiales::TECLAS.iter().map(|t| t.0).collect::<Vec<_>>().join(", ")
            ),
            Tipo::NombreMaquina => "de 1 a 63 letras sin acentos, dígitos o guiones",
            Tipo::Persona => "nombre de una cuenta (minúsculas, dígitos, `.`, `-`, `_`), o vacío",
            Tipo::Texto => "texto libre de hasta 1024 bytes, sin comillas (puede quedar vacío)",
            Tipo::Modo => "`automatico` o `ANCHOxALTO@HZ` (el `@HZ` se puede omitir)",
            Tipo::Direccion => "`automatica` o una dirección IPv4 con su prefijo, como `192.168.1.5/24`",
            Tipo::Ip => "una dirección IPv4, o vacío",
            Tipo::Ips => "direcciones IPv4 separadas por comas, o vacío",
            Tipo::Servidores => "nombres o direcciones separados por comas, o vacío",
            Tipo::Zona => "diferencia con UTC como `-06:00` o `+05:30`",
            Tipo::Elegido(automatico) => return format!("`{}` o un nombre como lo da la orden `pantallas`", automatico),
            Tipo::Ventilador => "`automatico`, un por ciento (`60%`), o una curva `GRADOS:PORCIENTO` separada por comas, en orden de temperatura (`40:30, 70:60, 85:100`)",
            Tipo::Potencia => "`fabrica` o un número de vatios",
            Tipo::Tramo => "`fabrica` o `MINIMO-MAXIMO` en MHz",
            Tipo::Monitores => {
                "monitores separados por comas (puede quedar vacía); cada uno es su nombre como lo da la orden `pantallas` y sus opciones \
                 separadas por espacios: `apagado=si`, `modo=ANCHOxALTO@HZ`, `lugar=` (`izquierda`, `derecha`, `arriba`, `abajo` o `X:Y`), \
                 `escala=` (50 a 400, en porcentaje), `giro=` (90, 180 o 270, hacia la derecha), `bits=` (6, 8, 10, 12 o 16), `hdr=si` y `variable=si`"
            }
        };
        String::from(s)
    }
}

pub(super) fn nombre_de_programa(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Nombre de un objeto, una curva o unos fotogramas.
pub(super) fn identificador(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
}

/// Si `texto` es la acción que dice `forma`; las mayúsculas se reemplazan.
fn sigue_forma(forma: &str, palabras: &[&str]) -> bool {
    let mut n = 0;
    for f in forma.split_whitespace() {
        if f == "TEXTO" {
            return palabras.len() > n;
        }
        let Some(p) = palabras.get(n) else { return false };
        let bien = match f {
            "PROGRAMA" | "NOMBRE" => nombre_de_programa(p),
            "DIRECCION" => super::escritorio::DIRECCIONES.contains(p),
            "N" => matches!(p.parse::<u32>(), Ok(1..=9)),
            "NUMERO" => p.parse::<i64>().is_ok(),
            _ => f == *p,
        };
        if !bien {
            return false;
        }
        n += 1;
    }
    n == palabras.len()
}

fn accion(texto: &str) -> Option<String> {
    let palabras: Vec<&str> = texto.split_whitespace().collect();
    super::acciones().any(|a| sigue_forma(a.0, &palabras)).then(|| palabras.join(" "))
}

fn ipv4(t: &str) -> bool {
    let mut n = 0;
    t.split('.').all(|p| {
        n += 1;
        !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u8>().is_ok()
    }) && n == 4
}

fn en_rango(t: &str, a: i64, b: i64) -> Option<i64> {
    t.parse::<i64>().ok().filter(|v| (a..=b).contains(v))
}

/// En milésimas.
fn decimal(t: &str) -> Option<i64> {
    let (signo, resto) = t.strip_prefix('-').map_or((1, t), |r| (-1, r));
    let (entera, parte) = resto.split_once('.').map_or((resto, None), |(e, p)| (e, Some(p)));
    let cifras = |s: &str, n: usize| !s.is_empty() && s.len() <= n && s.bytes().all(|b| b.is_ascii_digit());
    if !cifras(entera, 9) || parte.is_some_and(|p| !cifras(p, 3)) {
        return None;
    }
    let milesimas = parte.map_or(Some(0), |p| format!("{:0<3}", p).parse::<i64>().ok())?;
    Some(signo * (entera.parse::<i64>().ok()? * 1000 + milesimas))
}

fn elementos(t: &str) -> Vec<&str> {
    t.split(',').map(str::trim).filter(|x| !x.is_empty()).collect()
}

fn color(v: &str) -> Option<String> {
    entorno::configuracion::color(v).map(|_| v.to_ascii_lowercase())
}

fn pintura(v: &str) -> Option<String> {
    if v == "nada" {
        return Some(v.to_string());
    }
    if v.starts_with('#') {
        return color(v);
    }
    let (funcion, resto) = v.split_once('(')?;
    let dentro = resto.strip_suffix(')')?;
    let mut abiertos = 0i32;
    let parejos = dentro.chars().all(|c| {
        abiertos += match c {
            '(' => 1,
            ')' => -1,
            _ => 0,
        };
        abiertos >= 0
    }) && abiertos == 0;
    let bien = ["lineal", "radial", "conico", "imagen"].contains(&funcion) && !dentro.trim().is_empty() && parejos && v.len() <= 1024;
    bien.then(|| v.to_string())
}

fn sombra(v: &str) -> Option<String> {
    if v == "nada" {
        return Some(v.to_string());
    }
    let mut s = Vec::new();
    for una in v.split(';').map(str::trim).filter(|x| !x.is_empty()) {
        let palabras: Vec<&str> = una.split_whitespace().collect();
        let (tinte, medidas) = palabras.split_last()?;
        if !(2..=4).contains(&medidas.len()) || medidas.iter().any(|m| en_rango(m, -10000, 10000).is_none()) {
            return None;
        }
        color(tinte)?;
        s.push(palabras.join(" "));
    }
    (!s.is_empty() && s.len() <= 16).then(|| s.join("; "))
}

fn animacion(v: &str) -> Option<String> {
    if v == "nada" {
        return Some(v.to_string());
    }
    let mut s = Vec::new();
    for una in v.split(';').map(str::trim).filter(|x| !x.is_empty()) {
        let p: Vec<&str> = una.split_whitespace().collect();
        let bien = (1..=5).contains(&p.len())
            && identificador(p[0])
            && p.get(1).is_none_or(|d| en_rango(d.strip_suffix("ms").unwrap_or(d), 0, 600_000).is_some())
            && p.get(2).is_none_or(|c| identificador(c))
            && p.get(3).is_none_or(|r| *r == "infinito" || en_rango(r, 0, 1_000_000).is_some())
            && p.get(4).is_none_or(|m| identificador(m));
        if !bien {
            return None;
        }
        s.push(p.join(" "));
    }
    (!s.is_empty() && s.len() <= 8).then(|| s.join("; "))
}

/// La forma canónica de `v`, o `None` si no es de ese tipo.
pub(super) fn canonico(tipo: &Tipo, v: &str) -> Option<String> {
    use Tipo::*;
    let igual = |ok: bool| ok.then(|| String::from(v));
    match tipo {
        SiNo => match v {
            "si" | "sí" => Some("si".to_string()),
            "no" => Some("no".to_string()),
            _ => None,
        },
        Entero(a, b) => en_rango(v, *a, *b).map(|n| n.to_string()),
        Decimal(a, b) => igual(decimal(v).is_some_and(|n| (a.saturating_mul(1000)..=b.saturating_mul(1000)).contains(&n))),
        Color => color(v),
        Pintura => pintura(v),
        Medidas => {
            let p: Vec<&str> = v.split_whitespace().collect();
            ((1..=4).contains(&p.len()) && p.iter().all(|m| en_rango(m, -10000, 10000).is_some())).then(|| p.join(" "))
        }
        Sombra => sombra(v),
        Curva => igual(identificador(v)),
        Animacion => animacion(v),
        Letra => {
            let l = elementos(v);
            (!l.is_empty() && l.len() <= 16 && l.iter().all(|x| x.len() <= 64)).then(|| l.join(","))
        }
        Ruta => igual(v.len() <= 1024),
        Textos => (v.len() <= 1024).then(|| elementos(v).join(",")),
        Accion => {
            if v.is_empty() {
                return igual(true);
            }
            accion(v)
        }
        Opcion(o) => igual(o.contains(&v)),
        Lista(opciones) => {
            let l = elementos(v);
            let buena = l.iter().enumerate().all(|(i, x)| {
                if opciones.is_empty() { nombre_de_programa(x) } else { opciones.contains(x) && !l[..i].contains(x) }
            });
            buena.then(|| l.join(","))
        }
        Distribucion => igual(teclado::existe(v)),
        Distribuciones => {
            let l = elementos(v);
            l.iter().all(|x| teclado::existe(x)).then(|| l.join(","))
        }
        Reasignaciones => igual(teclado::opciones::reasignaciones(v).1.is_empty()),
        Especiales => igual(teclado::especiales::cambios(v).1.is_empty()),
        NombreMaquina => igual((1..=63).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')),
        Persona => igual(v.len() <= 32 && v.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))),
        Texto => igual(v.len() <= 1024),
        Modo => {
            if v == "automatico" {
                return igual(true);
            }
            let (medida, hz) = v.split_once('@').map_or((v, None), |(m, h)| (m, Some(h)));
            let (ancho, alto) = medida.split_once('x')?;
            igual(en_rango(ancho, 320, 16384).is_some() && en_rango(alto, 200, 16384).is_some() && hz.is_none_or(|h| en_rango(h, 1, 1000).is_some()))
        }
        Direccion => igual(v == "automatica" || v.split_once('/').is_some_and(|(d, p)| ipv4(d) && en_rango(p, 1, 32).is_some())),
        Ip => igual(v.is_empty() || ipv4(v)),
        Ips => {
            let l = elementos(v);
            l.iter().all(|x| ipv4(x)).then(|| l.join(","))
        }
        Servidores => {
            let l = elementos(v);
            l.iter().all(|x| x.len() <= 253 && x.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))).then(|| l.join(","))
        }
        Zona => {
            let resto = v.strip_prefix('+').or_else(|| v.strip_prefix('-'))?;
            let (h, m) = resto.split_once(':')?;
            igual(h.len() == 2 && m.len() == 2 && en_rango(h, 0, 14).is_some() && en_rango(m, 0, 59).is_some())
        }
        Elegido(automatico) => {
            igual(v == *automatico || (!v.is_empty() && v.len() <= 64 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))))
        }
        Monitores => entorno::pantallas::leer(v).ok().map(|l| entorno::pantallas::escribir(&l)),
        Ventilador => entorno::grafica::ventilador(v).map(|x| entorno::grafica::escribir_ventilador(&x)),
        Potencia => igual(entorno::grafica::potencia(v).is_some()),
        Tramo => igual(entorno::grafica::tramo(v).is_some()),
    }
}
