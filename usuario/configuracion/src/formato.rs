//! El texto de la configuración: `[seccion]`, `nombre = valor` y comentarios
//! con `#`. Se guardan las líneas tal como están, de modo que cambiar una clave
//! no toca comentarios, orden, líneas en blanco ni espacios de lo demás.
//!
//! `#` abre un comentario al principio de la línea (tras los espacios) y, después
//! de un valor, solo si lo precede un espacio y no empieza un color (`#RRGGBB`
//! o `#RRGGBBAA` seguido de espacio, coma, `;`, `)` o fin de línea). Por eso un
//! comentario al final de una línea se escribe con un espacio tras el `#`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Lo que es una línea, con la sección en la que cae.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clase<'a> {
    Vacia,
    Comentario,
    Seccion(String),
    Clave { seccion: String, nombre: String, valor: &'a str },
    Mala(&'static str),
}

#[derive(Clone, Debug, Default)]
pub struct Documento {
    /// Cada línea con su fin de línea.
    lineas: Vec<String>,
}

fn nombre_valido(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || "_+".contains(c))
}

/// `tipo`, `tipo.objeto`, `tipo:estado` o `tipo.objeto:estado`.
fn encabezado_valido(n: &str) -> bool {
    !n.is_empty() && n.len() <= 160 && n.chars().all(|c| c.is_ascii_alphanumeric() || "_+-.:".contains(c))
}

fn empieza_color(desde: &str) -> bool {
    let Some(h) = desde.strip_prefix('#') else { return false };
    let n = h.bytes().take_while(u8::is_ascii_hexdigit).count();
    (n == 6 || n == 8) && h[n..].chars().next().is_none_or(|c| c.is_whitespace() || ",;)".contains(c))
}

/// Lo que queda de `texto` (lo que sigue al `=`) sin su comentario.
pub fn sin_comentario(texto: &str) -> &str {
    let mut antes_espacio = true;
    for (i, c) in texto.char_indices() {
        if c == '#' && antes_espacio && !empieza_color(&texto[i..]) {
            return &texto[..i];
        }
        antes_espacio = c.is_whitespace();
    }
    texto
}

/// La línea sin fin de línea ni la marca de orden de bytes.
fn cuerpo(linea: &str) -> &str {
    linea.trim_start_matches('\u{feff}').trim_end_matches(['\n', '\r'])
}

/// El texto partido por sus encabezados, cada trozo con el suyo y los
/// comentarios pegados encima; lo de antes del primero va con él.
pub fn trozos(texto: &str) -> Vec<(String, String)> {
    let lineas: Vec<&str> = texto.split_inclusive('\n').collect();
    let mut inicios: Vec<(usize, String)> = Vec::new();
    for (i, linea) in lineas.iter().enumerate() {
        let Some(resto) = cuerpo(linea).trim().strip_prefix('[') else { continue };
        let nombre = resto.split(']').next().unwrap_or("").trim().to_ascii_lowercase();
        let mut desde = i;
        while desde > 0 && cuerpo(lineas[desde - 1]).trim().starts_with('#') {
            desde -= 1;
        }
        inicios.push((desde, nombre));
    }
    if inicios.is_empty() {
        return alloc::vec![(String::new(), String::from(texto))];
    }
    inicios[0].0 = 0;
    let fines: Vec<usize> = inicios.iter().skip(1).map(|x| x.0).chain([lineas.len()]).collect();
    inicios.into_iter().zip(fines).map(|((desde, nombre), hasta)| (nombre, lineas[desde..hasta].concat())).collect()
}

impl Documento {
    pub fn leer(texto: &str) -> Documento {
        Documento { lineas: texto.split_inclusive('\n').map(String::from).collect() }
    }

    pub fn texto(&self) -> String {
        self.lineas.concat()
    }

    /// Cada línea con su número (desde 1).
    pub fn lineas(&self) -> Vec<(usize, Clase<'_>)> {
        let mut seccion = String::new();
        let mut v = Vec::with_capacity(self.lineas.len());
        for (i, linea) in self.lineas.iter().enumerate() {
            let t = cuerpo(linea).trim();
            let clase = if t.is_empty() {
                Clase::Vacia
            } else if t.starts_with('#') {
                Clase::Comentario
            } else if let Some(resto) = t.strip_prefix('[') {
                match resto.split_once(']') {
                    Some((n, cola)) if encabezado_valido(n.trim()) && (cola.trim().is_empty() || cola.trim().starts_with('#')) => {
                        seccion = n.trim().to_ascii_lowercase();
                        Clase::Seccion(seccion.clone())
                    }
                    _ => {
                        // Lo que siga no se sabe de qué sección es.
                        seccion = String::from("?");
                        Clase::Mala("el nombre de sección está mal escrito: se escribe [seccion]")
                    }
                }
            } else if let Some((n, valor)) = t.split_once('=') {
                let n = n.trim();
                if seccion.is_empty() {
                    Clase::Mala("la clave está antes de la primera [seccion]")
                } else if !nombre_valido(n) {
                    Clase::Mala("el nombre de la clave está mal escrito")
                } else {
                    Clase::Clave { seccion: seccion.clone(), nombre: n.to_ascii_lowercase(), valor: sin_comentario(valor).trim() }
                }
            } else {
                Clase::Mala("la línea no es un comentario, una [seccion] ni «nombre = valor»")
            };
            v.push((i + 1, clase));
        }
        v
    }

    fn fin(&self) -> &'static str {
        if self.lineas.first().is_some_and(|l| l.ends_with("\r\n")) { "\r\n" } else { "\n" }
    }

    /// La última línea (índice desde 0) que da valor a la clave: es la que vale.
    fn buscar(&self, seccion: &str, nombre: &str) -> Option<usize> {
        self.lineas()
            .iter()
            .rev()
            .find(|(_, c)| matches!(c, Clase::Clave { seccion: s, nombre: n, .. } if s == seccion && n == nombre))
            .map(|(n, _)| n - 1)
    }

    fn insertar(&mut self, en: usize, texto: String) {
        let fin = self.fin();
        if en > 0 && !self.lineas[en - 1].ends_with('\n') {
            self.lineas[en - 1].push_str(fin);
        }
        self.lineas.insert(en, format!("{}{}", texto, fin));
    }

    /// Cambia el valor de la clave; si no está, la agrega al final de su
    /// sección, que crea si falta. `valor` no lleva fin de línea ni comentario.
    pub fn fijar(&mut self, seccion: &str, nombre: &str, valor: &str) {
        if let Some(i) = self.buscar(seccion, nombre) {
            let linea = &mut self.lineas[i];
            let Some(igual) = linea.find('=') else { return };
            let resto = &linea[igual + 1..];
            let util = sin_comentario(resto.trim_end_matches(['\n', '\r']));
            let viejo = util.trim();
            if viejo.is_empty() {
                linea.insert_str(igual + 1, &format!(" {}", valor));
            } else {
                let inicio = igual + 1 + (util.len() - util.trim_start().len());
                linea.replace_range(inicio..inicio + viejo.len(), valor);
            }
            return;
        }
        let nueva = if valor.is_empty() { format!("{} =", nombre) } else { format!("{} = {}", nombre, valor) };
        // Tras la última clave de la sección; sin claves, tras su encabezado y
        // los comentarios pegados a él.
        let (mut despues, mut en_cabecera, mut dentro) = (None, false, false);
        for (n, c) in self.lineas() {
            match c {
                Clase::Seccion(s) => {
                    dentro = s == seccion;
                    en_cabecera = dentro;
                    if dentro {
                        despues = Some(n);
                    }
                }
                Clase::Clave { .. } if dentro => {
                    despues = Some(n);
                    en_cabecera = false;
                }
                Clase::Comentario if en_cabecera => despues = Some(n),
                _ => en_cabecera = false,
            }
        }
        match despues {
            Some(n) => self.insertar(n, nueva),
            None => {
                if self.lineas.last().is_some_and(|l| !cuerpo(l).trim().is_empty()) {
                    self.insertar(self.lineas.len(), String::new());
                }
                self.insertar(self.lineas.len(), format!("[{}]", seccion));
                self.insertar(self.lineas.len(), nueva);
            }
        }
    }

    /// Quita todas las líneas de la clave. Devuelve si había alguna.
    pub fn quitar(&mut self, seccion: &str, nombre: &str) -> bool {
        let mut habia = false;
        while let Some(i) = self.buscar(seccion, nombre) {
            self.lineas.remove(i);
            habia = true;
        }
        habia
    }
}
