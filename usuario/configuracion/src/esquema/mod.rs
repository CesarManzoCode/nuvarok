//! La única fuente de lo que se puede configurar: cada clave con su tipo, su
//! valor de fábrica y su explicación. De aquí salen la comprobación, los
//! archivos iniciales, la guía que lee una IA y lo que rige.
//!
//! Este archivo es el motor; cada tema va en el suyo y declara su archivo, si es
//! personal o de la máquina, sus secciones y sus claves.
//!
//! Una clave completa es `ENCABEZADO.nombre`, y el encabezado es el de la
//! sección: `tipo`, `tipo.objeto`, `tipo:estado` o `tipo.objeto:estado`.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::formato::sin_comentario;

mod caja;
mod textos;
mod tipos;

pub mod animaciones;
pub mod aspecto;
pub mod barra;
pub mod efectos;
pub mod escritorio;
pub mod fondo;
pub mod maquina;
pub mod paneles;
pub mod programas;
pub mod terminal;
pub mod ventanas;
pub mod widgets;

pub use caja::CAJA;
pub use escritorio::atajos_de_fabrica;
pub use textos::{DE_FABRICA, LEEME_EMPIEZA, archivos_iniciales, archivos_personales, guia, guias, leeme};
pub use tipos::Tipo;

static MODULOS: &[&[Tema]] = &[
    maquina::TEMAS,
    escritorio::TEMAS,
    aspecto::TEMAS,
    ventanas::TEMAS,
    efectos::TEMAS,
    animaciones::TEMAS,
    fondo::TEMAS,
    barra::TEMAS,
    paneles::TEMAS,
    widgets::TEMAS,
    terminal::TEMAS,
    programas::TEMAS,
];

/// Cuándo se nota un cambio, si la clave no dice otra cosa.
const YA: &str = "al momento";
/// Pasos de herencia que se siguen.
const MAX_HERENCIA: usize = 8;

pub struct Clave {
    /// Sin la sección.
    pub nombre: &'static str,
    pub tipo: Tipo,
    pub fabrica: &'static str,
    /// La clave completa de la que toma el valor si no se escribe; vacío = ninguna.
    pub hereda: &'static str,
    /// Cuándo se nota un cambio.
    pub cuando: &'static str,
    /// Lo que va en el comentario del archivo.
    pub corta: &'static str,
    pub explica: &'static str,
    pub ejemplos: &'static [&'static str],
}

pub const fn clave(
    nombre: &'static str,
    tipo: Tipo,
    fabrica: &'static str,
    corta: &'static str,
    explica: &'static str,
    ejemplos: &'static [&'static str],
) -> Clave {
    Clave { nombre, tipo, fabrica, hereda: "", cuando: YA, corta, explica, ejemplos }
}

impl Clave {
    pub const fn cuando(mut self, cuando: &'static str) -> Clave {
        self.cuando = cuando;
        self
    }

    pub const fn hereda(mut self, de: &'static str) -> Clave {
        self.hereda = de;
        self
    }
}

/// Un tipo abierto: admite las claves que `clave` acepte.
#[derive(Clone, Copy)]
pub struct Abierta {
    /// La forma canónica del nombre, o por qué no vale.
    pub clave: fn(&str) -> Result<String, String>,
    pub valor: Tipo,
    /// Lo que trae de fábrica (solo sin objetos).
    pub fabrica: fn() -> Vec<(String, String)>,
}

/// Para un tipo abierto: letras, dígitos y `_`.
pub fn nombre_libre(n: &str) -> Result<String, String> {
    if n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && !n.is_empty() {
        Ok(String::from(n))
    } else {
        Err(format!("«{}» no es un nombre: letras, dígitos y «_»", n))
    }
}

pub fn sin_fabrica() -> Vec<(String, String)> {
    Vec::new()
}

pub struct Seccion {
    pub nombre: &'static str,
    pub para: &'static str,
    pub claves: &'static [Clave],
    /// Admite `[nombre.OBJETO]`.
    pub objetos: bool,
    /// Admite `[nombre:ESTADO]` y `[nombre.OBJETO:ESTADO]`.
    pub estados: &'static [&'static str],
    /// Tiene además las claves de `CAJA`.
    pub caja: bool,
    /// Lo de fábrica propio de este tipo: `("fondo", "#000000")`,
    /// `(":activa.fondo", "=colores.realce")` o `(".reloj.color", …)`. Con `=`
    /// delante, hereda de esa clave.
    pub de_fabrica: &'static [(&'static str, &'static str)],
    pub abierta: Option<Abierta>,
}

impl Seccion {
    pub const fn nueva(nombre: &'static str, para: &'static str, claves: &'static [Clave]) -> Seccion {
        Seccion { nombre, para, claves, objetos: false, estados: &[], caja: false, de_fabrica: &[], abierta: None }
    }

    pub const fn con_objetos(mut self) -> Seccion {
        self.objetos = true;
        self
    }

    pub const fn con_estados(mut self, estados: &'static [&'static str]) -> Seccion {
        self.estados = estados;
        self
    }

    pub const fn con_caja(mut self) -> Seccion {
        self.caja = true;
        self
    }

    pub const fn con_fabrica(mut self, de_fabrica: &'static [(&'static str, &'static str)]) -> Seccion {
        self.de_fabrica = de_fabrica;
        self
    }

    pub const fn abierta(mut self, abierta: Abierta) -> Seccion {
        self.abierta = Some(abierta);
        self
    }

    /// La clave fija o de caja con ese nombre.
    pub fn clave(&'static self, nombre: &str) -> Option<&'static Clave> {
        self.todas().find(|c| c.nombre == nombre)
    }

    /// Las propias y, detrás, las de caja que no estén entre ellas.
    pub fn todas(&'static self) -> impl Iterator<Item = &'static Clave> {
        let de_caja: &'static [Clave] = if self.caja { CAJA } else { &[] };
        self.claves.iter().chain(de_caja.iter().filter(move |c| !self.claves.iter().any(|p| p.nombre == c.nombre)))
    }

    fn es_de_caja(&self, nombre: &str) -> bool {
        self.caja && !self.claves.iter().any(|c| c.nombre == nombre) && CAJA.iter().any(|c| c.nombre == nombre)
    }
}

/// Un archivo de la configuración y lo que va en él.
pub struct Tema {
    pub archivo: &'static str,
    pub para: &'static str,
    /// Cada persona puede tener lo suyo; si no, es de la máquina.
    pub personal: bool,
    pub secciones: &'static [Seccion],
    /// Nombres viejos que siguen valiendo: `(viejo, nuevo)`, claves completas.
    pub alias: &'static [(&'static str, &'static str)],
    /// Acciones que este tema agrega: `(forma, explicación)`.
    pub acciones: &'static [(&'static str, &'static str)],
    /// Texto, todo comentado, que sigue en el archivo personal: para el tema
    /// cuyas claves son de secciones de otro.
    pub ejemplo: &'static str,
}

impl Tema {
    pub const fn nuevo(archivo: &'static str, para: &'static str, personal: bool, secciones: &'static [Seccion]) -> Tema {
        Tema { archivo, para, personal, secciones, alias: &[], acciones: &[], ejemplo: "" }
    }

    pub const fn con_alias(mut self, alias: &'static [(&'static str, &'static str)]) -> Tema {
        self.alias = alias;
        self
    }

    pub const fn con_acciones(mut self, acciones: &'static [(&'static str, &'static str)]) -> Tema {
        self.acciones = acciones;
        self
    }

    pub const fn con_ejemplo(mut self, ejemplo: &'static str) -> Tema {
        self.ejemplo = ejemplo;
        self
    }

    pub fn vacio(&self) -> bool {
        self.secciones.is_empty() && self.ejemplo.is_empty()
    }

    /// El archivo sin `.txt`.
    pub fn corto(&self) -> &'static str {
        self.archivo.strip_suffix(".txt").unwrap_or(self.archivo)
    }
}

pub fn temas() -> impl Iterator<Item = &'static Tema> {
    MODULOS.iter().flat_map(|m| m.iter())
}

/// Cada sección con su tema.
pub fn secciones() -> impl Iterator<Item = (&'static Tema, &'static Seccion)> {
    temas().flat_map(|t| t.secciones.iter().map(move |s| (t, s)))
}

pub fn seccion(nombre: &str) -> Option<(&'static Tema, &'static Seccion)> {
    secciones().find(|(_, s)| s.nombre == nombre)
}

pub fn acciones() -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    temas().flat_map(|t| t.acciones.iter())
}

fn alias() -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    temas().flat_map(|t| t.alias.iter())
}

/// El nombre de ahora de una clave que pudo llamarse de otro modo.
fn actual(nombre: &str) -> &str {
    alias().find(|a| a.0 == nombre).map_or(nombre, |a| a.1)
}

/// Las partes de un encabezado: `tipo[.objeto][:estado]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Encabezado<'a> {
    pub tipo: &'a str,
    pub objeto: &'a str,
    pub estado: &'a str,
}

pub fn partir(encabezado: &str) -> Encabezado<'_> {
    let (nombre, estado) = encabezado.split_once(':').unwrap_or((encabezado, ""));
    let (tipo, objeto) = nombre.split_once('.').unwrap_or((nombre, ""));
    Encabezado { tipo, objeto, estado }
}

/// Comprueba un encabezado y da su tema, su sección y sus partes.
pub fn encabezado(texto: &str) -> Result<(&'static Tema, &'static Seccion, Encabezado<'_>), String> {
    let e = partir(texto);
    let (t, s) = seccion(e.tipo).ok_or_else(|| format!("[{}] no es una sección de la configuración", e.tipo))?;
    let nombre = texto.split(':').next().unwrap_or(texto);
    if nombre.contains('.') {
        if !s.objetos {
            return Err(format!("[{}] no admite objetos", e.tipo));
        }
        if !tipos::identificador(e.objeto) {
            return Err(format!("«{}» no es un nombre de objeto: minúsculas, dígitos, «_» y «-»", e.objeto));
        }
    }
    if texto.contains(':') && !s.estados.contains(&e.estado) {
        let cuales = if s.estados.is_empty() { String::from("ninguno") } else { s.estados.join(", ") };
        return Err(format!("[{}] no tiene el estado «{}»; los que tiene: {}", e.tipo, e.estado, cuales));
    }
    Ok((t, s, e))
}

/// Cambiarla pide super sudo.
pub fn protegida(clave: &str) -> bool {
    clave.starts_with("ancla.") || clave.starts_with("grafica.") || clave == "sistema.entrada_automatica"
}

fn tema_de(clave: &str) -> Option<&'static Tema> {
    let (cabecera, _) = actual(clave).rsplit_once('.')?;
    seccion(partir(cabecera).tipo).map(|x| x.0)
}

/// Si cada persona puede tener la suya.
pub fn es_personal(clave: &str) -> bool {
    tema_de(clave).is_some_and(|t| t.personal)
}

/// El archivo de su tema.
pub fn archivo_de(clave: &str) -> Option<&'static str> {
    tema_de(clave).map(|t| t.archivo)
}

/// El archivo en que va una sección.
pub fn archivo_de_seccion(encabezado: &str) -> Option<&'static str> {
    seccion(partir(encabezado).tipo).map(|x| x.0.archivo)
}

/// Si en ese encabezado había claves que ahora se llaman de otro modo.
pub fn es_vieja(encabezado: &str) -> bool {
    alias().any(|a| a.0.rsplit_once('.').is_some_and(|x| x.0 == encabezado))
}

/// El nombre canónico de una clave que existe (o puede existir, en un tipo
/// abierto).
pub fn nombre_canonico(nombre: &str) -> Result<String, String> {
    let nombre = actual(nombre);
    let no = || format!("«{}» no es una clave de la configuración", nombre);
    let (cabecera, corto) = nombre.rsplit_once('.').ok_or_else(no)?;
    let (_, s, e) = encabezado(cabecera).map_err(|_| no())?;
    let corto = match s.clave(corto) {
        Some(c) => String::from(c.nombre),
        None => match &s.abierta {
            Some(a) if e.estado.is_empty() => (a.clave)(corto)?,
            _ => return Err(no()),
        },
    };
    Ok(format!("{}.{}", cabecera, corto))
}

/// La declaración de una clave completa, si es fija o de caja.
pub fn buscar_clave(nombre: &str) -> Option<&'static Clave> {
    let (cabecera, corto) = actual(nombre).rsplit_once('.')?;
    seccion(partir(cabecera).tipo)?.1.clave(corto)
}

/// Comprueba un valor y da la clave y el valor en su forma canónica; `Err`
/// dice el porqué.
pub fn comprobar(nombre: &str, valor: &str) -> Result<(String, String), String> {
    let nombre = nombre_canonico(nombre)?;
    let v = valor.trim();
    if v.chars().any(char::is_control) {
        return Err(format!("«{}»: el valor no puede llevar saltos de línea ni caracteres de control", nombre));
    }
    // Lo que se escribe tiene que leerse igual.
    if sin_comentario(&format!(" {}", v)).trim() != v {
        return Err(format!("«{}»: el valor no puede llevar un espacio seguido de `#`, que abre un comentario", nombre));
    }
    let no = || format!("«{}» no es una clave de la configuración", nombre);
    let (cabecera, corto) = nombre.rsplit_once('.').ok_or_else(no)?;
    let (_, s) = seccion(partir(cabecera).tipo).ok_or_else(no)?;
    let tipo = match s.clave(corto) {
        // Sin poner.
        Some(c) if v.is_empty() && c.fabrica.is_empty() => return Ok((nombre, String::new())),
        Some(c) => c.tipo,
        None => {
            let a = s.abierta.as_ref().ok_or_else(no)?;
            if v.is_empty() {
                return Err(format!("«{}» no tiene valor", nombre));
            }
            a.valor
        }
    };
    if let (Tipo::Monitores, Err(e)) = (tipo, entorno::pantallas::leer(v)) {
        return Err(format!("«{}»: {}; es {}", nombre, e, tipo.descripcion()));
    }
    match tipos::canonico(&tipo, v) {
        Some(c) => Ok((nombre, c)),
        None => Err(format!("«{}» no puede valer «{}»: es {}", nombre, v, tipo.descripcion())),
    }
}

/// Lo de fábrica de una clave bajo un prefijo (`""`, `:estado`, `.objeto`…):
/// el valor y de quién hereda.
fn declarado(s: &'static Seccion, prefijo: &str, c: &'static Clave) -> (&'static str, &'static str) {
    let propio = s.de_fabrica.iter().find(|(n, _)| {
        if prefijo.is_empty() {
            *n == c.nombre
        } else {
            n.strip_prefix(prefijo).and_then(|r| r.strip_prefix('.')) == Some(c.nombre)
        }
    });
    match propio {
        Some((_, v)) => v.strip_prefix('=').map_or((*v, ""), |de| ("", de)),
        None if prefijo.is_empty() => (c.fabrica, c.hereda),
        None => ("", ""),
    }
}

/// Lo escrito en la clave o en la primera de las que hereda; sin nada escrito,
/// el primer valor de fábrica de esa cadena.
fn resolver(s: &'static Seccion, prefijo: &str, c: &'static Clave, escritas: &BTreeMap<String, String>) -> String {
    if let Some(v) = escritas.get(&format!("{}{}.{}", s.nombre, prefijo, c.nombre)) {
        return v.clone();
    }
    let (mut primera, mut de) = declarado(s, prefijo, c);
    for _ in 0..MAX_HERENCIA {
        if de.is_empty() {
            break;
        }
        let meta = actual(de);
        if let Some(v) = escritas.get(meta) {
            return v.clone();
        }
        let Some((cabecera, corto)) = meta.rsplit_once('.') else { break };
        let tipo = partir(cabecera).tipo;
        let Some((_, otra)) = seccion(tipo) else { break };
        let Some(k) = otra.clave(corto) else { break };
        let (fabrica, sigue) = declarado(otra, &cabecera[tipo.len()..], k);
        if primera.is_empty() {
            primera = fabrica;
        }
        de = sigue;
    }
    String::from(primera)
}

/// Lo que rige con lo escrito (claves canónicas con valores buenos) y los
/// objetos en el orden en que aparecen.
pub fn regir(escritas: &BTreeMap<String, String>, objetos: &[(String, String)]) -> BTreeMap<String, String> {
    // Una clave de caja escrita vacía es como si no estuviera.
    let mut escritas = escritas.clone();
    escritas.retain(|k, v| {
        !v.is_empty() || !k.rsplit_once('.').is_some_and(|(c, n)| seccion(partir(c).tipo).is_some_and(|(_, s)| s.es_de_caja(n)))
    });
    let mut m = BTreeMap::new();
    for (_, s) in secciones() {
        for c in s.todas() {
            let v = resolver(s, "", c, &escritas);
            if !v.is_empty() || !s.es_de_caja(c.nombre) {
                m.insert(format!("{}.{}", s.nombre, c.nombre), v);
            }
        }
        for (entrada, _) in s.de_fabrica.iter().filter(|(n, _)| n.starts_with([':', '.'])) {
            let Some((prefijo, corto)) = entrada.rsplit_once('.') else { continue };
            let Some(c) = s.clave(corto) else { continue };
            let v = resolver(s, prefijo, c, &escritas);
            if !v.is_empty() {
                m.insert(format!("{}{}", s.nombre, entrada), v);
            }
        }
        if let Some(a) = &s.abierta
            && !s.objetos
        {
            for (n, v) in (a.fabrica)() {
                m.insert(format!("{}.{}", s.nombre, n), v);
            }
        }
    }
    m.extend(escritas);
    for (tipo, objeto) in objetos {
        let lista = m.entry(format!("objetos.{}", tipo)).or_insert_with(String::new);
        if !lista.is_empty() {
            lista.push(',');
        }
        lista.push_str(objeto);
    }
    for (viejo, nuevo) in alias() {
        match m.get(*nuevo).cloned() {
            Some(v) => drop(m.insert(String::from(*viejo), v)),
            None => drop(m.remove(*viejo)),
        }
    }
    m
}

/// Todas las claves con su valor de fábrica.
pub fn fabrica() -> BTreeMap<String, String> {
    regir(&BTreeMap::new(), &[])
}
