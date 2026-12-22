//! De un renglón a órdenes: comillas, `\`, `;`, `&&`, `|`, `<`, `>`, `>>`,
//! asignaciones y `$variables`. Las variables se sustituyen al ejecutar, para
//! que `x=1; escribir $x` las vea.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parte {
    /// Texto; con `citado` sus `*` y `?` no son comodines.
    Texto { texto: String, citado: bool },
    Variable { nombre: String, citado: bool },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Palabra(pub Vec<Parte>);

/// Un carácter ya sustituido; `comodin` si aún actúa como `*` o `?`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Letra {
    pub c: char,
    pub comodin: bool,
}

impl Palabra {
    /// Si el renglón traía exactamente `texto`, sin comillas ni variables.
    pub fn es(&self, texto: &str) -> bool {
        matches!(&self.0[..], [Parte::Texto { texto: t, citado: false }] if t == texto)
    }

    pub fn expandir(&self, variable: &dyn Fn(&str) -> String) -> Vec<Letra> {
        let mut salida = Vec::new();
        for parte in &self.0 {
            match parte {
                Parte::Texto { texto, citado } => {
                    salida.extend(texto.chars().map(|c| Letra { c, comodin: !citado && matches!(c, '*' | '?') }));
                }
                Parte::Variable { nombre, .. } => {
                    salida.extend(variable(nombre).chars().map(|c| Letra { c, comodin: false }));
                }
            }
        }
        salida
    }

    pub fn texto(&self, variable: &dyn Fn(&str) -> String) -> String {
        self.expandir(variable).iter().map(|l| l.c).collect()
    }

    /// Si no aporta ni un argumento vacío: una variable sin comillas que no vale nada.
    pub fn solo_variables_sueltas(&self) -> bool {
        self.0.iter().all(|p| matches!(p, Parte::Variable { citado: false, .. }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redireccion {
    Desde,
    Hacia,
    Agregar,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Orden {
    pub asignaciones: Vec<(String, Palabra)>,
    pub palabras: Vec<Palabra>,
    pub redirecciones: Vec<(Redireccion, Palabra)>,
}

impl Orden {
    fn vacia(&self) -> bool {
        self.asignaciones.is_empty() && self.palabras.is_empty() && self.redirecciones.is_empty()
    }
}

/// Órdenes unidas por `|`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tuberia {
    pub ordenes: Vec<Orden>,
    /// Vino tras `&&`: corre solo si la anterior salió bien.
    pub si_bien: bool,
}

pub fn nombre_de_variable(n: &str) -> bool {
    let mut c = n.chars();
    c.next().is_some_and(|c| c.is_alphabetic() || c == '_') && c.all(|c| c.is_alphanumeric() || c == '_')
}

enum Pieza {
    Palabra(Palabra),
    Punto,
    Ambas,
    Tubo,
    Redir(Redireccion),
}

#[derive(Default)]
struct Armando {
    partes: Vec<Parte>,
    texto: String,
    citado: bool,
    hay: bool,
}

impl Armando {
    fn cerrar_texto(&mut self) {
        if !self.texto.is_empty() {
            self.partes.push(Parte::Texto { texto: core::mem::take(&mut self.texto), citado: self.citado });
        }
    }

    fn meter(&mut self, c: char, citado: bool) {
        if self.citado != citado {
            self.cerrar_texto();
            self.citado = citado;
        }
        self.texto.push(c);
        self.hay = true;
    }

    fn soltar(&mut self, piezas: &mut Vec<Pieza>) {
        self.cerrar_texto();
        if self.hay {
            // `""` es un argumento vacío: queda un texto citado sin nada.
            if self.partes.is_empty() {
                self.partes.push(Parte::Texto { texto: String::new(), citado: true });
            }
            piezas.push(Pieza::Palabra(Palabra(core::mem::take(&mut self.partes))));
            self.hay = false;
        }
    }
}

type Letras<'a> = core::iter::Peekable<core::str::Chars<'a>>;

/// Tras un `$`: el nombre y si era una variable.
fn variable(c: &mut Letras<'_>) -> Result<Option<String>, String> {
    let llaves = c.next_if_eq(&'{').is_some();
    let mut nombre = String::new();
    while let Some(x) = c.next_if(|x| x.is_alphanumeric() || *x == '_') {
        nombre.push(x);
    }
    if llaves {
        if c.next_if_eq(&'}').is_none() || nombre.is_empty() {
            return Err(String::from("«${» sin un nombre y su «}»"));
        }
    } else if nombre.is_empty() {
        return Ok(None);
    }
    Ok(Some(nombre))
}

fn piezas(renglon: &str) -> Result<Vec<Pieza>, String> {
    let mut salida = Vec::new();
    let mut a = Armando::default();
    let mut c = renglon.chars().peekable();
    while let Some(x) = c.next() {
        match x {
            ' ' | '\t' | '\r' => a.soltar(&mut salida),
            '#' if !a.hay => break,
            ';' | '\n' => {
                a.soltar(&mut salida);
                salida.push(Pieza::Punto);
            }
            '|' => {
                a.soltar(&mut salida);
                if c.next_if_eq(&'|').is_some() {
                    return Err(String::from("«||» no existe aquí: se une con «;» o con «&&»"));
                }
                salida.push(Pieza::Tubo);
            }
            '&' => {
                a.soltar(&mut salida);
                if c.next_if_eq(&'&').is_none() {
                    return Err(String::from("un «&» solo no hace nada; para lanzar sin esperar: lanzar --aparte <programa>"));
                }
                salida.push(Pieza::Ambas);
            }
            '<' => {
                a.soltar(&mut salida);
                salida.push(Pieza::Redir(Redireccion::Desde));
            }
            '>' => {
                a.soltar(&mut salida);
                let r = if c.next_if_eq(&'>').is_some() { Redireccion::Agregar } else { Redireccion::Hacia };
                salida.push(Pieza::Redir(r));
            }
            '\\' => match c.next() {
                Some(y) => a.meter(y, true),
                None => return Err(String::from("el renglón termina en «\\» y no hay qué escapar")),
            },
            '\'' => {
                a.cerrar_texto();
                a.citado = true;
                a.hay = true;
                loop {
                    match c.next() {
                        Some('\'') => break,
                        Some(y) => a.meter(y, true),
                        None => return Err(String::from("falta cerrar la comilla '")),
                    }
                }
            }
            '"' => {
                a.cerrar_texto();
                a.citado = true;
                a.hay = true;
                loop {
                    match c.next() {
                        Some('"') => break,
                        Some('\\') => match c.next() {
                            Some(y @ ('"' | '\\' | '$')) => a.meter(y, true),
                            Some('n') => a.meter('\n', true),
                            Some('t') => a.meter('\t', true),
                            Some(y) => {
                                a.meter('\\', true);
                                a.meter(y, true);
                            }
                            None => return Err(String::from("falta cerrar la comilla \"")),
                        },
                        Some('$') => match variable(&mut c)? {
                            Some(nombre) => {
                                a.cerrar_texto();
                                a.partes.push(Parte::Variable { nombre, citado: true });
                            }
                            None => a.meter('$', true),
                        },
                        Some(y) => a.meter(y, true),
                        None => return Err(String::from("falta cerrar la comilla \"")),
                    }
                }
            }
            '$' => match variable(&mut c)? {
                Some(nombre) => {
                    a.cerrar_texto();
                    a.partes.push(Parte::Variable { nombre, citado: false });
                    a.hay = true;
                }
                None => a.meter('$', false),
            },
            y => a.meter(y, false),
        }
    }
    a.soltar(&mut salida);
    Ok(salida)
}

/// `nombre=valor` al principio de una orden.
fn asignacion(p: &Palabra) -> Option<(String, Palabra)> {
    let Some(Parte::Texto { texto, citado: false }) = p.0.first() else { return None };
    let (nombre, resto) = texto.split_once('=')?;
    if !nombre_de_variable(nombre) {
        return None;
    }
    let mut valor = Vec::new();
    if !resto.is_empty() {
        valor.push(Parte::Texto { texto: String::from(resto), citado: false });
    }
    valor.extend_from_slice(&p.0[1..]);
    Some((String::from(nombre), Palabra(valor)))
}

pub fn analizar(renglon: &str) -> Result<Vec<Tuberia>, String> {
    let mut lista = Vec::new();
    let mut tuberia = Tuberia::default();
    let mut orden = Orden::default();
    let mut falta: Option<&str> = None;
    let mut piezas = piezas(renglon)?.into_iter();
    let cortar = |orden: &mut Orden, tuberia: &mut Tuberia, con: &str| -> Result<(), String> {
        if orden.vacia() {
            return Err(format!("falta una orden antes de «{}»", con));
        }
        tuberia.ordenes.push(core::mem::take(orden));
        Ok(())
    };
    while let Some(p) = piezas.next() {
        match p {
            Pieza::Palabra(p) => {
                falta = None;
                match asignacion(&p) {
                    Some(a) if orden.palabras.is_empty() => orden.asignaciones.push(a),
                    _ => orden.palabras.push(p),
                }
            }
            Pieza::Redir(r) => match piezas.next() {
                Some(Pieza::Palabra(p)) => {
                    falta = None;
                    orden.redirecciones.push((r, p));
                }
                _ => return Err(String::from("tras «<», «>» o «>>» va un nombre de archivo")),
            },
            Pieza::Tubo => {
                cortar(&mut orden, &mut tuberia, "|")?;
                falta = Some("|");
            }
            Pieza::Punto => {
                if falta.is_some() {
                    break;
                }
                if orden.vacia() && tuberia.ordenes.is_empty() {
                    continue;
                }
                cortar(&mut orden, &mut tuberia, ";")?;
                lista.push(core::mem::take(&mut tuberia));
            }
            Pieza::Ambas => {
                cortar(&mut orden, &mut tuberia, "&&")?;
                lista.push(core::mem::take(&mut tuberia));
                tuberia.si_bien = true;
                falta = Some("&&");
            }
        }
    }
    if let Some(con) = falta {
        return Err(format!("falta una orden después de «{}»", con));
    }
    if !orden.vacia() {
        tuberia.ordenes.push(orden);
    }
    if !tuberia.ordenes.is_empty() {
        lista.push(tuberia);
    }
    Ok(lista)
}
