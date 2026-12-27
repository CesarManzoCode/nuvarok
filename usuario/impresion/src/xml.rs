//! XML lo justo para leer lo que contestan los equipos (eSCL, WSD): un árbol de
//! elementos con su nombre local (sin prefijo), sus atributos y su texto. Lo que
//! viene de la red es hostil: tiene tope de tamaño, de nodos y de profundidad.

use alloc::string::String;
use alloc::vec::Vec;

const MAX_NODOS: usize = 20_000;
const MAX_PROFUNDIDAD: usize = 32;

#[derive(Default)]
pub struct Elemento {
    pub nombre: String,
    atributos: Vec<(String, String)>,
    pub hijos: Vec<Elemento>,
    pub texto: String,
}

impl Elemento {
    pub fn atributo(&self, nombre: &str) -> Option<&str> {
        self.atributos.iter().find(|(n, _)| n == nombre).map(|(_, v)| v.as_str())
    }

    pub fn hijo(&self, nombre: &str) -> Option<&Elemento> {
        self.hijos.iter().find(|h| h.nombre == nombre)
    }

    /// El primero con ese nombre, a cualquier profundidad.
    pub fn buscar(&self, nombre: &str) -> Option<&Elemento> {
        if self.nombre == nombre {
            return Some(self);
        }
        self.hijos.iter().find_map(|h| h.buscar(nombre))
    }

    /// Todos los que se llamen así, a cualquier profundidad.
    pub fn todos<'a>(&'a self, nombre: &str, salida: &mut Vec<&'a Elemento>) {
        if self.nombre == nombre {
            salida.push(self);
        }
        for h in &self.hijos {
            h.todos(nombre, salida);
        }
    }

    /// El texto del primero con ese nombre, sin blancos alrededor.
    pub fn valor(&self, nombre: &str) -> Option<&str> {
        self.buscar(nombre).map(|e| e.texto.trim())
    }

    pub fn numero(&self, nombre: &str) -> Option<u32> {
        self.valor(nombre).and_then(|v| v.parse().ok())
    }
}

/// Para meter un texto propio dentro de un documento.
pub fn escapar(texto: &str) -> String {
    let mut s = String::with_capacity(texto.len());
    for c in texto.chars() {
        match c {
            '&' => s.push_str("&amp;"),
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            '"' => s.push_str("&quot;"),
            '\'' => s.push_str("&apos;"),
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => s.push(c),
        }
    }
    s
}

fn sin_entidades(texto: &str, salida: &mut String) {
    let mut resto = texto;
    while let Some(i) = resto.find('&') {
        let (antes, desde) = resto.split_at(i);
        salida.push_str(antes);
        let fin = desde.bytes().take(12).position(|b| b == b';');
        let entidad = fin.and_then(|f| desde.get(1..f));
        let c = entidad.and_then(|e| match e {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => {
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
                salida.push(c);
                resto = desde.get(f + 1..).unwrap_or("");
            }
            _ => {
                salida.push('&');
                resto = desde.get(1..).unwrap_or("");
            }
        }
    }
    salida.push_str(resto);
}

fn local(nombre: &str) -> &str {
    nombre.rsplit(':').next().unwrap_or(nombre)
}

/// Lee `<nombre a="v" …` sin los signos.
fn etiqueta(dentro: &str) -> Elemento {
    let dentro = dentro.trim();
    let fin = dentro.find(|c: char| c.is_whitespace()).unwrap_or(dentro.len());
    let (nombre, mut resto) = dentro.split_at(fin);
    let mut e = Elemento { nombre: String::from(local(nombre)), ..Elemento::default() };
    while let Some(igual) = resto.find('=') {
        let (clave, cola) = resto.split_at(igual);
        let cola = cola.get(1..).unwrap_or("").trim_start();
        let Some(comilla) = cola.chars().next().filter(|&c| c == '"' || c == '\'') else { break };
        let cola = cola.get(1..).unwrap_or("");
        let Some(cierra) = cola.find(comilla) else { break };
        let mut valor = String::new();
        sin_entidades(cola.get(..cierra).unwrap_or(""), &mut valor);
        if e.atributos.len() < 32 {
            e.atributos.push((String::from(local(clave.trim())), valor));
        }
        resto = cola.get(cierra + 1..).unwrap_or("");
    }
    e
}

/// El elemento raíz del documento; `None` si no está bien formado.
pub fn leer(bytes: &[u8]) -> Option<Elemento> {
    let texto = core::str::from_utf8(bytes).ok()?;
    let mut abiertos: Vec<Elemento> = alloc::vec![Elemento::default()];
    let mut nodos = 0;
    let mut resto = texto;
    while let Some(i) = resto.find('<') {
        let (antes, desde) = resto.split_at(i);
        sin_entidades(antes, &mut abiertos.last_mut()?.texto);
        if let Some(cola) = desde.strip_prefix("<!--") {
            resto = cola.split_once("-->")?.1;
        } else if let Some(cola) = desde.strip_prefix("<![CDATA[") {
            let (dentro, despues) = cola.split_once("]]>")?;
            abiertos.last_mut()?.texto.push_str(dentro);
            resto = despues;
        } else if let Some(cola) = desde.strip_prefix("<?") {
            resto = cola.split_once("?>")?.1;
        } else if let Some(cola) = desde.strip_prefix("<!") {
            resto = cola.split_once('>')?.1;
        } else if let Some(cola) = desde.strip_prefix("</") {
            let (nombre, despues) = cola.split_once('>')?;
            let e = abiertos.pop()?;
            if e.nombre != local(nombre.trim()) {
                return None;
            }
            abiertos.last_mut()?.hijos.push(e);
            resto = despues;
        } else {
            let (dentro, despues) = desde.get(1..)?.split_once('>')?;
            nodos += 1;
            if nodos > MAX_NODOS || abiertos.len() > MAX_PROFUNDIDAD {
                return None;
            }
            match dentro.strip_suffix('/') {
                Some(vacio) => abiertos.last_mut()?.hijos.push(etiqueta(vacio)),
                None => abiertos.push(etiqueta(dentro)),
            }
            resto = despues;
        }
    }
    if abiertos.len() != 1 {
        return None;
    }
    abiertos.pop()?.hijos.into_iter().next()
}
