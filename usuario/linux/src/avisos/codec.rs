//! Mensajes de D-Bus, lo que hace falta para atender avisos. Lo que llega es de
//! programas cualesquiera: cada largo se comprueba antes de usarlo. Solo usa
//! `alloc`, para poder probarlo fuera.

use alloc::string::String;
use alloc::vec::Vec;

/// Un mensaje más largo se tira sin guardarlo.
pub const MAXIMO: usize = 4 * 1024 * 1024;
/// La cabecera más larga que se entiende.
pub const MAXIMO_CABECERA: usize = 64 * 1024;
/// Variantes y estructuras metidas unas en otras.
const HONDO: u32 = 32;

pub const LLAMADA: u8 = 1;
pub const RESPUESTA: u8 = 2;
pub const ERROR: u8 = 3;
pub const SENAL: u8 = 4;
pub const SIN_RESPUESTA: u8 = 1;

const RUTA: u8 = 1;
const INTERFAZ: u8 = 2;
const MIEMBRO: u8 = 3;
const NOMBRE_ERROR: u8 = 4;
const RESPONDE_A: u8 = 5;
const DESTINO: u8 = 6;
const REMITENTE: u8 = 7;
const FIRMA: u8 = 8;

#[derive(Clone, Debug, Default)]
pub struct Cabecera {
    pub tipo: u8,
    pub banderas: u8,
    pub grande: bool,
    pub serie: u32,
    pub responde_a: u32,
    pub ruta: String,
    pub interfaz: String,
    pub miembro: String,
    pub error: String,
    pub remitente: String,
    pub firma: String,
    /// Dónde empieza el cuerpo y cuánto mide el mensaje.
    pub cuerpo: usize,
    pub total: usize,
}

/// Lee de un mensaje; las alineaciones cuentan desde el principio de `datos`.
pub struct Lector<'a> {
    datos: &'a [u8],
    pub en: usize,
    grande: bool,
}

impl<'a> Lector<'a> {
    pub fn nuevo(datos: &'a [u8], grande: bool) -> Lector<'a> {
        Lector { datos, en: 0, grande }
    }

    pub fn alinear(&mut self, n: usize) -> Option<()> {
        let en = self.en.checked_next_multiple_of(n)?;
        (en <= self.datos.len()).then(|| self.en = en)
    }

    fn tomar(&mut self, n: usize) -> Option<&'a [u8]> {
        let t = self.datos.get(self.en..self.en.checked_add(n)?)?;
        self.en += n;
        Some(t)
    }

    pub fn byte(&mut self) -> Option<u8> {
        self.tomar(1).map(|b| b[0])
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.alinear(4)?;
        let b = *self.tomar(4)?.first_chunk::<4>()?;
        Some(if self.grande { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    }

    fn cadena(&mut self, largo: usize) -> Option<&'a str> {
        let t = self.tomar(largo)?;
        (self.byte()? == 0).then_some(())?;
        core::str::from_utf8(t).ok()
    }

    /// `s` u `o`.
    pub fn texto(&mut self) -> Option<&'a str> {
        let n = self.u32()? as usize;
        self.cadena(n)
    }

    /// `g`.
    pub fn firma(&mut self) -> Option<&'a str> {
        let n = usize::from(self.byte()?);
        self.cadena(n)
    }

    /// El comienzo de un arreglo cuyos elementos se alinean a `a`: dónde acaba.
    pub fn arreglo(&mut self, a: usize) -> Option<usize> {
        let n = self.u32()? as usize;
        self.alinear(a)?;
        self.en.checked_add(n).filter(|f| *f <= self.datos.len())
    }

    /// Salta un valor del primer tipo de `firma` y devuelve lo que sigue.
    pub fn saltar<'f>(&mut self, firma: &'f [u8], hondo: u32) -> Option<&'f [u8]> {
        if hondo > HONDO {
            return None;
        }
        let (t, mut resto) = firma.split_first()?;
        match t {
            b'y' => drop(self.byte()?),
            b'n' | b'q' => {
                self.alinear(2)?;
                self.tomar(2)?;
            }
            b'b' | b'i' | b'u' | b'h' => drop(self.u32()?),
            b'x' | b't' | b'd' => {
                self.alinear(8)?;
                self.tomar(8)?;
            }
            b's' | b'o' => drop(self.texto()?),
            b'g' => drop(self.firma()?),
            b'v' => {
                let f = self.firma()?;
                self.saltar(f.as_bytes(), hondo + 1)?;
            }
            // El largo basta: no hace falta mirar dentro.
            b'a' => {
                let elemento = *resto.first()?;
                self.en = self.arreglo(alineacion(elemento))?;
                resto = tras_tipo(resto, 0)?;
            }
            b'(' | b'{' => {
                self.alinear(8)?;
                while !matches!(resto.first()?, b')' | b'}') {
                    resto = self.saltar(resto, hondo + 1)?;
                }
                resto = &resto[1..];
            }
            _ => return None,
        }
        Some(resto)
    }
}

fn alineacion(tipo: u8) -> usize {
    match tipo {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'x' | b't' | b'd' | b'(' | b'{' => 8,
        _ => 4,
    }
}

/// Lo que sigue al primer tipo completo de una firma.
fn tras_tipo(firma: &[u8], hondo: u32) -> Option<&[u8]> {
    if hondo > HONDO {
        return None;
    }
    let (t, mut resto) = firma.split_first()?;
    match t {
        b'a' => tras_tipo(resto, hondo + 1),
        b'(' | b'{' => {
            while !matches!(resto.first()?, b')' | b'}') {
                resto = tras_tipo(resto, hondo + 1)?;
            }
            Some(&resto[1..])
        }
        _ => Some(resto),
    }
}

/// Cuánto miden la cabecera (con su relleno) y el cuerpo; `Ok(None)` si aún no
/// llegó lo bastante y `Err` si no se puede seguir leyendo la conexión.
pub fn medidas(datos: &[u8]) -> Result<Option<(usize, usize)>, ()> {
    let Some(b) = datos.first_chunk::<16>() else { return Ok(None) };
    let grande = match b[0] {
        b'l' => false,
        b'B' => true,
        _ => return Err(()),
    };
    let numero = |i: usize| {
        let n = [b[i], b[i + 1], b[i + 2], b[i + 3]];
        (if grande { u32::from_be_bytes(n) } else { u32::from_le_bytes(n) }) as usize
    };
    let (cuerpo, campos) = (numero(4), numero(12));
    if b[3] != 1 || campos > MAXIMO_CABECERA || cuerpo > 128 * 1024 * 1024 {
        return Err(());
    }
    Ok(Some(((16 + campos).next_multiple_of(8), cuerpo)))
}

/// La cabecera; `datos` trae al menos lo que dijo `medidas` de ella.
pub fn cabecera(datos: &[u8]) -> Option<Cabecera> {
    let (antes, cuerpo) = medidas(datos).ok()??;
    let grande = datos[0] == b'B';
    let mut l = Lector::nuevo(datos.get(..antes)?, grande);
    l.en = 8;
    let mut c = Cabecera { tipo: datos[1], banderas: datos[2], grande, cuerpo: antes, total: antes + cuerpo, ..Cabecera::default() };
    c.serie = l.u32()?;
    let fin = l.arreglo(8)?;
    while l.en < fin {
        l.alinear(8)?;
        let campo = l.byte()?;
        let firma = l.firma()?;
        match (campo, firma) {
            (RUTA, "o") => c.ruta = l.texto()?.into(),
            (INTERFAZ, "s") => c.interfaz = l.texto()?.into(),
            (MIEMBRO, "s") => c.miembro = l.texto()?.into(),
            (NOMBRE_ERROR, "s") => c.error = l.texto()?.into(),
            (RESPONDE_A, "u") => c.responde_a = l.u32()?,
            (REMITENTE, "s") => c.remitente = l.texto()?.into(),
            (FIRMA, "g") => c.firma = l.firma()?.into(),
            _ => drop(l.saltar(firma.as_bytes(), 0)?),
        }
    }
    Some(c)
}

/// Escribe, siempre en orden menor primero.
#[derive(Default)]
pub struct Escritor(pub Vec<u8>);

impl Escritor {
    pub fn alinear(&mut self, n: usize) {
        self.0.resize(self.0.len().next_multiple_of(n), 0);
    }

    pub fn u32(&mut self, v: u32) -> &mut Escritor {
        self.alinear(4);
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn texto(&mut self, t: &str) -> &mut Escritor {
        self.u32(t.len() as u32);
        self.0.extend_from_slice(t.as_bytes());
        self.0.push(0);
        self
    }

    fn firma(&mut self, f: &str) {
        self.0.push(f.len() as u8);
        self.0.extend_from_slice(f.as_bytes());
        self.0.push(0);
    }

    pub fn textos(&mut self, v: &[&str]) -> &mut Escritor {
        self.u32(0);
        let (largo, desde) = (self.0.len() - 4, self.0.len());
        for t in v {
            self.texto(t);
        }
        let n = (self.0.len() - desde) as u32;
        self.0[largo..largo + 4].copy_from_slice(&n.to_le_bytes());
        self
    }
}

/// Lo que se manda.
#[derive(Default)]
pub struct Mensaje<'a> {
    pub tipo: u8,
    pub responde_a: u32,
    pub ruta: &'a str,
    pub interfaz: &'a str,
    pub miembro: &'a str,
    pub error: &'a str,
    pub destino: &'a str,
    pub firma: &'a str,
}

impl Mensaje<'_> {
    pub fn bytes(&self, serie: u32, cuerpo: &[u8]) -> Vec<u8> {
        let banderas = if self.tipo == LLAMADA { 0 } else { SIN_RESPUESTA };
        let mut e = Escritor(alloc::vec![b'l', self.tipo, banderas, 1]);
        e.u32(cuerpo.len() as u32).u32(serie).u32(0);
        let campos = [
            (RUTA, "o", self.ruta),
            (INTERFAZ, "s", self.interfaz),
            (MIEMBRO, "s", self.miembro),
            (NOMBRE_ERROR, "s", self.error),
            (DESTINO, "s", self.destino),
        ];
        for (campo, firma, valor) in campos {
            if !valor.is_empty() {
                e.alinear(8);
                e.0.push(campo);
                e.firma(firma);
                e.texto(valor);
            }
        }
        if self.responde_a != 0 {
            e.alinear(8);
            e.0.push(RESPONDE_A);
            e.firma("u");
            e.u32(self.responde_a);
        }
        if !self.firma.is_empty() {
            e.alinear(8);
            e.0.push(FIRMA);
            e.firma("g");
            e.firma(self.firma);
        }
        let n = (e.0.len() - 16) as u32;
        e.0[12..16].copy_from_slice(&n.to_le_bytes());
        e.alinear(8);
        e.0.extend_from_slice(cuerpo);
        e.0
    }
}

/// Lo que pide `Notify`.
#[derive(Debug, Default)]
pub struct Aviso<'a> {
    pub aplicacion: &'a str,
    pub reemplaza: u32,
    pub icono: &'a str,
    pub titulo: &'a str,
    pub cuerpo: &'a str,
    /// Identificador y rótulo.
    pub acciones: Vec<(&'a str, &'a str)>,
    pub urgencia: Option<u8>,
    pub categoria: &'a str,
    pub imagen: &'a str,
    pub escritorio: &'a str,
    pub valor: Option<i32>,
    pub etiqueta: &'a str,
    pub duracion: i32,
}

/// Acciones que se guardan como mucho, sin contar `default`.
pub const ACCIONES: usize = 6;

/// El cuerpo de un `Notify` (`susssasa{sv}i`).
pub fn aviso(datos: &[u8], grande: bool) -> Option<Aviso<'_>> {
    let mut l = Lector::nuevo(datos, grande);
    let mut a = Aviso {
        aplicacion: l.texto()?,
        reemplaza: l.u32()?,
        icono: l.texto()?,
        titulo: l.texto()?,
        cuerpo: l.texto()?,
        ..Aviso::default()
    };
    let fin = l.arreglo(4)?;
    while l.en < fin {
        let id = l.texto()?;
        if l.en >= fin {
            break;
        }
        let rotulo = l.texto()?;
        // La de `default` primero: es la del clic en el aviso.
        if id == "default" {
            a.acciones.insert(0, (id, rotulo));
            a.acciones.truncate(ACCIONES);
        } else if a.acciones.len() < ACCIONES {
            a.acciones.push((id, rotulo));
        }
    }
    let fin = l.arreglo(8)?;
    while l.en < fin {
        l.alinear(8)?;
        let clave = l.texto()?;
        let firma = l.firma()?;
        match (clave, firma) {
            ("urgency", "y") => a.urgencia = Some(l.byte()?),
            ("category", "s") => a.categoria = l.texto()?,
            ("image-path" | "image_path", "s") => a.imagen = l.texto()?,
            ("desktop-entry", "s") => a.escritorio = l.texto()?,
            ("value", "i" | "u") => a.valor = Some(l.u32()? as i32),
            ("x-dunst-stack-tag" | "x-canonical-private-synchronous", "s") => a.etiqueta = l.texto()?,
            _ => drop(l.saltar(firma.as_bytes(), 0)?),
        }
    }
    a.duracion = l.u32()? as i32;
    Some(a)
}

/// Hasta `tope` letras del texto, sin las marcas que admite un aviso (`b`, `i`,
/// `u`, `a`, `img`) y con sus entidades ya como letras. Otro `<` se queda.
pub fn sin_marcado(t: &str, tope: usize) -> String {
    let mut sale = String::new();
    let mut resto = t;
    let mut letras = 0;
    while letras < tope {
        let Some(c) = resto.chars().next() else { break };
        if c == '<'
            && let Some(fin) = resto.find('>')
        {
            let dentro = &resto[1..fin];
            let nombre = dentro.strip_prefix('/').unwrap_or(dentro);
            let nombre = nombre.split([' ', '/']).next().unwrap_or("");
            if matches!(nombre, "b" | "i" | "u" | "a" | "img") {
                resto = &resto[fin + 1..];
                continue;
            }
        }
        let mut letra = c;
        let mut largo = c.len_utf8();
        if c == '&'
            && let Some(fin) = resto.bytes().take(12).position(|b| b == b';')
        {
            let valor = match &resto[1..fin] {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                n => n.strip_prefix('#').and_then(|n| {
                    let v = match n.strip_prefix('x') {
                        Some(h) => u32::from_str_radix(h, 16),
                        None => n.parse(),
                    };
                    v.ok().and_then(char::from_u32)
                }),
            };
            if let Some(v) = valor {
                (letra, largo) = (v, fin + 1);
            }
        }
        sale.push(letra);
        letras += 1;
        resto = &resto[largo..];
    }
    sale
}
