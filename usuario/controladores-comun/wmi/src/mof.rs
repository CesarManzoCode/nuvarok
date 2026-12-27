//! El MOF binario: las clases con que el firmware describe sus bloques WMI.
//!
//! Formato (no está publicado; es el que genera `mofcomp.exe`): un encabezado
//! `FOMB`, versión, tamaños y los datos comprimidos (`descomprimir`); dentro,
//! `FOMB`, el largo, las clases y, aparte, los sabores de los calificadores, que
//! no hacen falta. Cada clase trae sus calificadores (`guid`), sus propiedades
//! (`WmiDataId` ordena los campos del bloque) y sus métodos (`WmiMethodId`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::descomprimir::descomprimir;

const FIRMA: u32 = 0x424d_4f46;
const VERSION: u32 = 1;
/// Un esquema descomprimido como mucho.
const MAXIMO: usize = 8 * 1024 * 1024;
const SIN_NOMBRE_APARTE: u32 = 0xffff_ffff;

/// El tipo de una propiedad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tipo {
    S8,
    U8,
    S16,
    U16,
    S32,
    U32,
    S64,
    U64,
    R32,
    R64,
    Cadena,
    Logico,
    Fecha,
    Caracter,
    /// Otra clase, por su nombre (`Dato::objeto`).
    Objeto,
    Desconocido(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Valor {
    Logico(bool),
    Entero(i32),
    Texto(String),
    /// Una lista (`ValueMap`, `Values`): no se lee.
    Otro,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Calificador {
    pub nombre: String,
    pub valor: Valor,
}

/// Una propiedad de una clase o un parámetro de un método.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dato {
    pub nombre: String,
    pub tipo: Tipo,
    pub arreglo: bool,
    /// Elementos de un arreglo de tamaño fijo.
    pub maximo: Option<u32>,
    pub objeto: Option<String>,
    pub calificadores: Vec<Calificador>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parametro {
    pub dato: Dato,
    pub entrada: bool,
    pub salida: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metodo {
    pub nombre: String,
    /// El número con que se lo llama (`WmiMethodId`).
    pub id: Option<u32>,
    /// En su orden.
    pub parametros: Vec<Parametro>,
    pub retorno: Option<Dato>,
    pub calificadores: Vec<Calificador>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Clase {
    pub nombre: String,
    pub superclase: Option<String>,
    /// El de su bloque, en mayúsculas y sin llaves.
    pub guia: Option<String>,
    pub calificadores: Vec<Calificador>,
    pub datos: Vec<Dato>,
    pub metodos: Vec<Metodo>,
}

fn entero(c: &[Calificador], nombre: &str) -> Option<u32> {
    c.iter().find(|q| q.nombre.eq_ignore_ascii_case(nombre)).and_then(|q| match q.valor {
        Valor::Entero(n) => u32::try_from(n).ok(),
        _ => None,
    })
}

fn cierto(c: &[Calificador], nombre: &str) -> bool {
    c.iter().any(|q| q.nombre.eq_ignore_ascii_case(nombre) && q.valor == Valor::Logico(true))
}

impl Clase {
    /// Los campos del bloque en el orden en que van en sus bytes.
    pub fn datos_en_orden(&self) -> Vec<&Dato> {
        let mut v: Vec<(u32, &Dato)> = self.datos.iter().filter_map(|d| entero(&d.calificadores, "WmiDataId").map(|n| (n, d))).collect();
        v.sort_by_key(|x| x.0);
        v.into_iter().map(|x| x.1).collect()
    }

    pub fn metodo(&self, nombre: &str) -> Option<&Metodo> {
        self.metodos.iter().find(|m| m.nombre.eq_ignore_ascii_case(nombre))
    }
}

// --- Lectura ------------------------------------------------------------------------------------

fn mal(que: &str) -> Fallo {
    Fallo::protocolo(format!("MOF binario: {}", que))
}

fn trozo(b: &[u8], desde: usize, largo: usize) -> Result<&[u8], Fallo> {
    desde.checked_add(largo).and_then(|fin| b.get(desde..fin)).ok_or_else(|| mal("un largo se sale"))
}

fn u32_en(b: &[u8], en: usize) -> Result<u32, Fallo> {
    let t = trozo(b, en, 4)?;
    Ok(u32::from_le_bytes([t[0], t[1], t[2], t[3]]))
}

fn largo_en(b: &[u8], en: usize) -> Result<usize, Fallo> {
    Ok(u32_en(b, en)? as usize)
}

/// El elemento que empieza en `en`, que mide lo que dice su primera palabra.
fn elemento(b: &[u8], en: usize) -> Result<&[u8], Fallo> {
    let largo = largo_en(b, en)?;
    if largo < 4 {
        return Err(mal("un elemento sin largo"));
    }
    trozo(b, en, largo)
}

/// `cuantos` elementos seguidos desde `en`, y dónde terminan.
fn elementos(b: &[u8], mut en: usize, cuantos: usize) -> Result<(Vec<&[u8]>, usize), Fallo> {
    if cuantos > b.len() / 4 {
        return Err(mal("más elementos de los que caben"));
    }
    let mut v = Vec::with_capacity(cuantos);
    for _ in 0..cuantos {
        let e = elemento(b, en)?;
        en += e.len();
        v.push(e);
    }
    Ok((v, en))
}

/// Un texto UTF-16, hasta su primer cero.
fn texto(b: &[u8]) -> String {
    let unidades = b.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).take_while(|u| *u != 0);
    char::decode_utf16(unidades).map(|c| c.unwrap_or('\u{fffd}')).collect()
}

/// `[largo, tipo, -, largo del nombre] nombre valor`.
fn calificador(b: &[u8]) -> Result<Calificador, Fallo> {
    let tipo = u32_en(b, 4)?;
    let n = largo_en(b, 12)?;
    let nombre = texto(trozo(b, 16, n)?);
    let resto = b.get(16 + n..).unwrap_or(&[]);
    let valor = match tipo {
        // Sin valor, es cierto.
        0x0b => Valor::Logico(resto.len() < 4 || u32_en(resto, 0)? != 0),
        0x03 => Valor::Entero(u32_en(resto, 0)? as i32),
        0x08 => Valor::Texto(texto(resto)),
        _ => Valor::Otro,
    };
    Ok(Calificador { nombre, valor })
}

/// `[largo, cuántos] calificadores`.
fn calificadores(b: &[u8], en: usize) -> Result<Vec<Calificador>, Fallo> {
    let cuantos = largo_en(b, en + 4)?;
    elementos(b, en + 8, cuantos)?.0.into_iter().map(calificador).collect()
}

fn tipo(codigo: u8) -> Tipo {
    match codigo {
        0x02 => Tipo::S16,
        0x03 => Tipo::S32,
        0x04 => Tipo::R32,
        0x05 => Tipo::R64,
        0x08 => Tipo::Cadena,
        0x0b => Tipo::Logico,
        0x0d => Tipo::Objeto,
        0x10 => Tipo::S8,
        0x11 => Tipo::U8,
        0x12 => Tipo::U16,
        0x13 => Tipo::U32,
        0x14 => Tipo::S64,
        0x15 => Tipo::U64,
        0x65 => Tipo::Fecha,
        0x67 => Tipo::Caracter,
        n => Tipo::Desconocido(n),
    }
}

/// `[largo, tipo, 0, largo del nombre | -1, hasta los calificadores] nombre …`.
fn dato(b: &[u8]) -> Result<Dato, Fallo> {
    let codigo = u32_en(b, 4)?;
    let nombre_aparte = u32_en(b, 12)?;
    let largo = largo_en(b, 16)?;
    let n = if nombre_aparte == SIN_NOMBRE_APARTE { largo } else { nombre_aparte as usize };
    let nombre = texto(trozo(b, 20, n)?);
    let en = largo.checked_add(20).ok_or_else(|| mal("un largo se sale"))?;
    let mut d = Dato { nombre, tipo: tipo(codigo as u8), arreglo: codigo >> 8 == 0x20, maximo: None, objeto: None, calificadores: Vec::new() };
    for q in calificadores(b, en)? {
        match &q.valor {
            Valor::Texto(t) if q.nombre.eq_ignore_ascii_case("CIMTYPE") => {
                d.objeto = t.strip_prefix("object:").map(String::from);
            }
            Valor::Entero(m) if d.arreglo && q.nombre.eq_ignore_ascii_case("MAX") => d.maximo = u32::try_from(*m).ok(),
            _ => d.calificadores.push(q),
        }
    }
    Ok(d)
}

/// Los elementos de una clase: propiedades declaradas y las del sistema
/// (`__CLASS`, `__SUPERCLASS`), que traen -1 donde las otras traen un largo.
fn propiedades(b: &[u8], desde: usize, clase: &mut Clase) -> Result<(), Fallo> {
    let largo = largo_en(b, desde)?;
    let cuantos = largo_en(b, desde + 4)?;
    let fin = desde.checked_add(largo).ok_or_else(|| mal("un largo se sale"))?;
    let (declarados, _) = elementos(b, desde + 8, cuantos)?;
    // Las del sistema pueden seguir después de las contadas.
    let mut sueltos = Vec::new();
    let mut en = fin;
    while en < b.len() {
        let e = elemento(b, en)?;
        en += e.len();
        sueltos.push(e);
    }
    for e in declarados.into_iter().chain(sueltos) {
        if e.len() >= 20 && u32_en(e, 16)? == SIN_NOMBRE_APARTE {
            let n = largo_en(e, 12)?;
            let nombre = texto(trozo(e, 20, n)?);
            let valor = e.get(20 + n..).unwrap_or(&[]);
            match nombre.as_str() {
                "__CLASS" => clase.nombre = texto(valor),
                "__SUPERCLASS" => clase.superclase = Some(texto(valor)),
                _ => {}
            }
        } else {
            clase.datos.push(dato(e)?);
        }
    }
    Ok(())
}

/// Los parámetros de un método: una o dos clases `__PARAMETERS` (entrada y
/// salida) cuyos campos se ordenan por `ID`.
fn parametros(b: &[u8], m: &mut Metodo) -> Result<(), Fallo> {
    let cuantos = largo_en(b, 8)?;
    let mut en = 16;
    let mut ordenados: Vec<(u32, Parametro)> = Vec::new();
    for _ in 0..cuantos.min(4) {
        let e = elemento(b, en)?;
        en += e.len();
        let datos = trozo(e, 20, largo_en(e, 12)?)?;
        let mut clase = Clase::default();
        propiedades(datos, 0, &mut clase)?;
        for d in clase.datos {
            if d.nombre == "ReturnValue" {
                m.retorno = Some(d);
                continue;
            }
            let Some(id) = entero(&d.calificadores, "ID") else { continue };
            let (entrada, salida) = (cierto(&d.calificadores, "in"), cierto(&d.calificadores, "out"));
            // Uno de entrada y salida viene en las dos.
            match ordenados.iter_mut().find(|p| p.0 == id) {
                Some((_, p)) => {
                    p.entrada |= entrada;
                    p.salida |= salida;
                }
                None => ordenados.push((id, Parametro { dato: d, entrada, salida })),
            }
        }
    }
    ordenados.sort_by_key(|p| p.0);
    m.parametros = ordenados.into_iter().map(|p| p.1).collect();
    Ok(())
}

/// `[largo, tipo, 0, largo del nombre | -1, total] nombre parámetros
/// calificadores`.
fn metodo(b: &[u8]) -> Result<Metodo, Fallo> {
    let aparte = u32_en(b, 12)?;
    let total = largo_en(b, 16)?;
    let n = if aparte == SIN_NOMBRE_APARTE { total } else { aparte as usize };
    let mut m = Metodo { nombre: texto(trozo(b, 20, n)?), id: None, parametros: Vec::new(), retorno: None, calificadores: Vec::new() };
    if aparte != SIN_NOMBRE_APARTE {
        let resto = total.checked_sub(n).ok_or_else(|| mal("un método mal medido"))?;
        parametros(trozo(b, 20 + n, resto)?, &mut m)?;
    }
    m.calificadores = calificadores(b, total.checked_add(20).ok_or_else(|| mal("un largo se sale"))?)?;
    m.id = entero(&m.calificadores, "WmiMethodId");
    Ok(m)
}

/// `[largo, 0, largo de los calificadores, largo de los datos, instancia]
/// datos métodos`. Las instancias no se leen.
fn clase(b: &[u8]) -> Result<Option<Clase>, Fallo> {
    if b.len() < 20 || u32_en(b, 16)? != 0 {
        return Ok(None);
    }
    let de_calificadores = largo_en(b, 8)?;
    let de_datos = largo_en(b, 12)?;
    let datos = trozo(b, 20, de_datos)?;
    let mut c = Clase::default();
    let cuantos = largo_en(datos, 4)?;
    for q in elementos(datos, 8, cuantos)?.0 {
        let q = calificador(q)?;
        match &q.valor {
            Valor::Texto(t) if q.nombre.eq_ignore_ascii_case("guid") => {
                c.guia = Some(t.trim_matches(['{', '}']).to_ascii_uppercase());
            }
            _ => c.calificadores.push(q),
        }
    }
    propiedades(datos, de_calificadores, &mut c)?;
    let en = 20 + de_datos;
    if en < b.len() {
        let cuantos = largo_en(b, en + 4)?;
        for m in elementos(b, en + 8, cuantos)?.0 {
            c.metodos.push(metodo(m)?);
        }
    }
    Ok(Some(c))
}

/// Las clases de un bloque de esquema, comprimido o no.
pub fn leer(bloque: &[u8]) -> Result<Vec<Clase>, Fallo> {
    if u32_en(bloque, 0)? != FIRMA {
        return Err(mal("sin la firma FOMB"));
    }
    let descomprimido;
    let datos: &[u8] = if u32_en(bloque, 4)? == VERSION {
        let comprimido = largo_en(bloque, 8)?;
        let entero = largo_en(bloque, 12)?;
        if entero > MAXIMO {
            return Err(mal("dice medir demasiado"));
        }
        descomprimido = descomprimir(trozo(bloque, 16, comprimido)?, entero)?;
        if descomprimido.len() != entero {
            return Err(mal("termina antes de lo declarado"));
        }
        &descomprimido
    } else {
        bloque
    };
    if u32_en(datos, 0)? != FIRMA {
        return Err(mal("los datos no traen su firma"));
    }
    // Lo que sigue al largo declarado son los sabores de los calificadores.
    let datos = trozo(datos, 0, largo_en(datos, 4)?)?;
    let raiz = datos.get(8..).ok_or_else(|| mal("sin clases"))?;
    let cuantas = largo_en(raiz, 8)?;
    let mut clases = Vec::new();
    for c in elementos(raiz, 12, cuantas)?.0 {
        if let Some(c) = clase(c)? {
            clases.push(c);
        }
    }
    Ok(clases)
}
