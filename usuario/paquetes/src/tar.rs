//! tar: v7, ustar, GNU (nombres largos y archivos dispersos) y pax (rutas,
//! tiempos con fracción, atributos extendidos y dispersos 0.0, 0.1 y 1.0).

use alloc::vec::Vec;

use crate::base64;
use crate::entrada::{Entrada, Tiempo, Tipo};
use crate::fuente::Fuente;
use crate::{Error, Leer, rutas};

/// Lo que se admite en una cabecera extendida o en un nombre largo.
const EXTENDIDO_MAXIMO: u64 = 1 << 20;
/// Tramos de datos de un archivo disperso.
const TRAMOS_MAXIMOS: usize = 1 << 18;

/// Lo que dicen las cabeceras previas sobre la entrada que viene.
#[derive(Clone, Default)]
struct Previo {
    ruta: Option<Vec<u8>>,
    destino: Option<Vec<u8>>,
    tamano: Option<u64>,
    uid: Option<u64>,
    gid: Option<u64>,
    usuario: Option<Vec<u8>>,
    grupo: Option<Vec<u8>>,
    modificado: Option<Tiempo>,
    atributos: Vec<(Vec<u8>, Vec<u8>)>,
    disperso_tramos: Vec<(u64, u64)>,
    disperso_desde: Option<u64>,
    disperso_nombre: Option<Vec<u8>>,
    disperso_tamano: Option<u64>,
    disperso_mayor: Option<u64>,
}

pub struct Tar<L: Leer> {
    fuente: Fuente<L>,
    globales: Previo,
    /// Bytes de la entrada que quedan en el archivo y su relleno.
    guardados: u64,
    relleno: u64,
    /// (posición, largo) de los datos que quedan, en orden.
    tramos: Vec<(u64, u64)>,
    tramo: usize,
    tamano: u64,
    posicion: u64,
    fin: bool,
}

const MAL: Error = Error::Datos("tar: cabecera inválida");

/// Un número de un campo: octal o, con el bit alto, en base 256.
fn numero(campo: &[u8]) -> Result<i64, Error> {
    match campo.first() {
        Some(&b) if b & 0x80 != 0 => {
            let negativo = b & 0x40 != 0;
            let mut n: i64 = if negativo { -1 } else { 0 };
            for (i, &c) in campo.iter().enumerate() {
                let c = if i == 0 && !negativo { c & 0x7f } else { c };
                n = n.checked_mul(256).ok_or(MAL)? | i64::from(c);
            }
            Ok(n)
        }
        _ => {
            let mut n = 0i64;
            for &c in campo.iter().skip_while(|&&c| c == b' ').take_while(|&&c| c != b' ' && c != 0) {
                if !(b'0'..=b'7').contains(&c) {
                    return Err(MAL);
                }
                n = n.checked_mul(8).ok_or(MAL)? + i64::from(c - b'0');
            }
            Ok(n)
        }
    }
}

fn natural(campo: &[u8]) -> Result<u64, Error> {
    u64::try_from(numero(campo)?).map_err(|_| MAL)
}

fn texto(campo: &[u8]) -> &[u8] {
    campo.split(|&c| c == 0).next().unwrap_or_default()
}

fn decimal(v: &[u8]) -> Result<u64, Error> {
    if v.is_empty() {
        return Err(MAL);
    }
    v.iter().try_fold(0u64, |n, &c| {
        let d = char::from(c).to_digit(10).ok_or(MAL)?;
        n.checked_mul(10).and_then(|n| n.checked_add(u64::from(d))).ok_or(MAL)
    })
}

/// Un tiempo de pax: segundos con signo y fracción.
fn tiempo(v: &[u8]) -> Result<Tiempo, Error> {
    let (negativo, v) = match v {
        [b'-', resto @ ..] => (true, resto),
        _ => (false, v),
    };
    let mut partes = v.splitn(2, |&c| c == b'.');
    let segundos = i64::try_from(decimal(partes.next().unwrap_or_default())?).map_err(|_| MAL)?;
    let mut nanos = 0u32;
    if let Some(f) = partes.next() {
        for i in 0..9 {
            let d = match f.get(i) {
                Some(c) => char::from(*c).to_digit(10).ok_or(MAL)?,
                None => 0,
            };
            nanos = nanos * 10 + d;
        }
    }
    Ok(match (negativo, nanos) {
        (false, _) => Tiempo { segundos, nanosegundos: nanos },
        (true, 0) => Tiempo { segundos: -segundos, nanosegundos: 0 },
        (true, _) => Tiempo { segundos: -segundos - 1, nanosegundos: 1_000_000_000 - nanos },
    })
}

/// `%XX` de los nombres de atributo de libarchive.
fn des_url(v: &[u8]) -> Vec<u8> {
    let mut r = Vec::new();
    let mut i = 0;
    while let Some(&c) = v.get(i) {
        let hex = |j: usize| v.get(j).and_then(|&c| char::from(c).to_digit(16));
        match (c, hex(i + 1), hex(i + 2)) {
            (b'%', Some(a), Some(b)) => {
                r.push((a * 16 + b) as u8);
                i += 3;
            }
            _ => {
                r.push(c);
                i += 1;
            }
        }
    }
    r
}

fn poner_atributo(a: &mut Vec<(Vec<u8>, Vec<u8>)>, nombre: &[u8], valor: Vec<u8>) -> Result<(), Error> {
    if let Some(x) = a.iter_mut().find(|(n, _)| n == nombre) {
        x.1 = valor;
    } else if a.len() < 1024 && !nombre.is_empty() && !nombre.contains(&0) {
        a.push((nombre.to_vec(), valor));
    } else {
        return Err(Error::Datos("tar: atributos extendidos inválidos"));
    }
    Ok(())
}

impl Previo {
    fn tramo(&mut self, posicion: u64, largo: u64) -> Result<(), Error> {
        if self.disperso_tramos.len() >= TRAMOS_MAXIMOS {
            return Err(Error::Limite("tar: archivo disperso con demasiados tramos"));
        }
        self.disperso_tramos.push((posicion, largo));
        Ok(())
    }

    /// Los registros «largo clave=valor\n» de una cabecera pax.
    fn pax(&mut self, mut d: &[u8]) -> Result<(), Error> {
        while !d.is_empty() {
            let espacio = d.iter().position(|&c| c == b' ').ok_or(MAL)?;
            let largo = usize::try_from(decimal(&d[..espacio])?).map_err(|_| MAL)?;
            if largo <= espacio + 1 || largo > d.len() || d[largo - 1] != b'\n' {
                return Err(MAL);
            }
            let registro = &d[espacio + 1..largo - 1];
            d = &d[largo..];
            let igual = registro.iter().position(|&c| c == b'=').ok_or(MAL)?;
            let (clave, v) = (&registro[..igual], &registro[igual + 1..]);
            // Un valor vacío deja la clave como si no estuviera.
            let texto = || (!v.is_empty()).then(|| v.to_vec());
            let num = || (!v.is_empty()).then(|| decimal(v)).transpose();
            match clave {
                b"path" => self.ruta = texto(),
                b"linkpath" => self.destino = texto(),
                b"size" => self.tamano = num()?,
                b"uid" => self.uid = num()?,
                b"gid" => self.gid = num()?,
                b"uname" => self.usuario = texto(),
                b"gname" => self.grupo = texto(),
                b"mtime" => self.modificado = (!v.is_empty()).then(|| tiempo(v)).transpose()?,
                b"GNU.sparse.major" => self.disperso_mayor = num()?,
                b"GNU.sparse.name" => self.disperso_nombre = texto(),
                b"GNU.sparse.size" | b"GNU.sparse.realsize" => self.disperso_tamano = num()?,
                b"GNU.sparse.offset" => self.disperso_desde = num()?,
                b"GNU.sparse.numbytes" => {
                    let desde = self.disperso_desde.take().ok_or(MAL)?;
                    self.tramo(desde, decimal(v)?)?;
                }
                b"GNU.sparse.map" => {
                    let mut n = v.split(|&c| c == b',');
                    while let Some(a) = n.next() {
                        let largo = n.next().ok_or(MAL)?;
                        self.tramo(decimal(a)?, decimal(largo)?)?;
                    }
                }
                _ => {
                    if let Some(n) = clave.strip_prefix(b"SCHILY.xattr.") {
                        poner_atributo(&mut self.atributos, n, v.to_vec())?;
                    } else if let Some(n) = clave.strip_prefix(b"LIBARCHIVE.xattr.") {
                        let mut valor = Vec::new();
                        // Sin relleno: se completa antes de decodificar.
                        let mut b64 = v.to_vec();
                        while b64.len() % 4 != 0 {
                            b64.push(b'=');
                        }
                        base64::decodificar(&b64, &mut valor).ok_or(MAL)?;
                        poner_atributo(&mut self.atributos, &des_url(n), valor)?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl<L: Leer> Tar<L> {
    pub fn nuevo(origen: L) -> Tar<L> {
        Tar {
            fuente: Fuente::nueva(origen),
            globales: Previo::default(),
            guardados: 0,
            relleno: 0,
            tramos: Vec::new(),
            tramo: 0,
            tamano: 0,
            posicion: 0,
            fin: false,
        }
    }

    fn datos_de_cabecera(&mut self, tamano: u64) -> Result<Vec<u8>, Error> {
        if tamano > EXTENDIDO_MAXIMO {
            return Err(Error::Limite("tar: cabecera extendida demasiado grande"));
        }
        let mut d = Vec::new();
        self.fuente.tomar_en(&mut d, tamano as usize)?;
        self.fuente.saltar((512 - tamano % 512) % 512)?;
        Ok(d)
    }

    fn cabecera(&mut self) -> Result<Option<[u8; 512]>, Error> {
        let c: [u8; 512] = self.fuente.tomar()?;
        if c.iter().all(|&b| b == 0) {
            return Ok(None);
        }
        let suma = numero(&c[148..156])?;
        let (mut sin_signo, mut con_signo) = (0i64, 0i64);
        for (i, &b) in c.iter().enumerate() {
            let b = if (148..156).contains(&i) { b' ' } else { b };
            sin_signo += i64::from(b);
            con_signo += i64::from(b as i8);
        }
        if suma != sin_signo && suma != con_signo {
            return Err(Error::Datos("tar: la suma de la cabecera no coincide"));
        }
        Ok(Some(c))
    }

    /// El mapa que va al principio de los datos de un disperso pax 1.0;
    /// devuelve los bytes que ocupa.
    fn mapa_1_0(&mut self, previo: &mut Previo, disponibles: u64) -> Result<u64, Error> {
        let mut usados = 0u64;
        let mut linea = |fuente: &mut Fuente<L>| -> Result<u64, Error> {
            let mut v = Vec::new();
            loop {
                if usados >= disponibles || v.len() > 20 {
                    return Err(MAL);
                }
                let b = fuente.byte_obligado()?;
                usados += 1;
                if b == b'\n' {
                    return decimal(&v);
                }
                v.push(b);
            }
        };
        let cuantos = linea(&mut self.fuente)?;
        for _ in 0..cuantos {
            let a = linea(&mut self.fuente)?;
            let b = linea(&mut self.fuente)?;
            previo.tramo(a, b)?;
        }
        let relleno = (512 - usados % 512) % 512;
        if relleno > disponibles - usados {
            return Err(MAL);
        }
        self.fuente.saltar(relleno)?;
        Ok(usados + relleno)
    }

    /// La entrada que sigue; el contenido se lee con `Leer` o `leer_tramo`.
    /// `None` al final, después de gastar lo que quede del flujo.
    pub fn siguiente(&mut self) -> Result<Option<Entrada>, Error> {
        if self.fin {
            return Ok(None);
        }
        self.fuente.saltar(self.guardados)?;
        self.fuente.saltar(self.relleno)?;
        self.guardados = 0;
        self.relleno = 0;
        self.tramos.clear();
        self.tramo = 0;
        self.tamano = 0;
        self.posicion = 0;
        let mut previo = self.globales.clone();
        let mut cabeceras = 0;
        loop {
            let Some(c) = self.cabecera()? else {
                self.fin = true;
                self.fuente.agotar()?;
                return Ok(None);
            };
            let tipo = c[156];
            let mut tamano = natural(&c[124..136])?;
            cabeceras += 1;
            if cabeceras > 64 {
                return Err(Error::Datos("tar: demasiadas cabeceras previas seguidas"));
            }
            match tipo {
                b'x' | b'X' => {
                    let d = self.datos_de_cabecera(tamano)?;
                    previo.pax(&d)?;
                    continue;
                }
                b'g' => {
                    let d = self.datos_de_cabecera(tamano)?;
                    self.globales.pax(&d)?;
                    previo = self.globales.clone();
                    continue;
                }
                b'L' => {
                    previo.ruta = Some(texto(&self.datos_de_cabecera(tamano)?).to_vec());
                    continue;
                }
                b'K' => {
                    previo.destino = Some(texto(&self.datos_de_cabecera(tamano)?).to_vec());
                    continue;
                }
                // La etiqueta del volumen.
                b'V' => {
                    self.datos_de_cabecera(tamano)?;
                    continue;
                }
                b'M' => return Err(Error::Datos("tar: parte de un archivo de varios volúmenes")),
                _ => {}
            }
            tamano = previo.tamano.unwrap_or(tamano);
            let posix = &c[257..263] == b"ustar\0";
            let mut nombre = texto(&c[..100]).to_vec();
            if posix && c[345] != 0 {
                let mut con_prefijo = texto(&c[345..500]).to_vec();
                con_prefijo.push(b'/');
                con_prefijo.append(&mut nombre);
                nombre = con_prefijo;
            }
            if let Some(n) = previo.disperso_nombre.take().or_else(|| previo.ruta.take()) {
                nombre = n;
            }
            let destino = previo.destino.take().unwrap_or_else(|| texto(&c[157..257]).to_vec());
            let mut e = Entrada {
                tipo: match tipo {
                    b'1' => Tipo::EnlaceDuro,
                    b'2' => Tipo::Simbolico,
                    b'3' => Tipo::Caracter,
                    b'4' => Tipo::Bloque,
                    b'5' | b'D' => Tipo::Directorio,
                    b'6' => Tipo::Tuberia,
                    0 | b'0' if nombre.last() == Some(&b'/') => Tipo::Directorio,
                    // Lo desconocido es un archivo corriente, como pide POSIX.
                    _ => Tipo::Archivo,
                },
                modo: (natural(&c[100..108])? & 0o7777) as u32,
                uid: previo.uid.map_or_else(|| natural(&c[108..116]), Ok)?,
                gid: previo.gid.map_or_else(|| natural(&c[116..124]), Ok)?,
                modificado: match previo.modificado {
                    Some(t) => t,
                    None => Tiempo { segundos: numero(&c[136..148])?, nanosegundos: 0 },
                },
                enlaces: 1,
                ..Entrada::default()
            };
            if c[257..262] == *b"ustar" {
                e.usuario = texto(&c[265..297]).to_vec();
                e.grupo = texto(&c[297..329]).to_vec();
                e.mayor = natural(&c[329..337])? as u32;
                e.menor = natural(&c[337..345])? as u32;
            }
            if let Some(u) = previo.usuario.take() {
                e.usuario = u;
            }
            if let Some(g) = previo.grupo.take() {
                e.grupo = g;
            }
            e.ruta = rutas::sanear(&nombre)?;
            if e.ruta.is_empty() && e.tipo != Tipo::Directorio {
                return Err(Error::Datos("tar: entrada sin nombre"));
            }
            match e.tipo {
                Tipo::EnlaceDuro => {
                    e.destino = rutas::sanear(&destino)?;
                    if e.destino.is_empty() {
                        return Err(Error::Datos("tar: enlace duro sin destino"));
                    }
                }
                Tipo::Simbolico => {
                    if destino.is_empty() || destino.len() > 4095 || destino.contains(&0) {
                        return Err(Error::Datos("tar: enlace simbólico con destino inválido"));
                    }
                    e.destino = destino;
                }
                _ => {}
            }
            e.atributos = core::mem::take(&mut previo.atributos);

            // Solo los archivos (y los volcados de directorio) traen datos.
            let trae_datos = e.tipo == Tipo::Archivo || tipo == b'D';
            if !trae_datos {
                return Ok(Some(e));
            }
            let mut real = None;
            if tipo == b'S' {
                for i in 0..4 {
                    let t = &c[386 + 24 * i..410 + 24 * i];
                    if t[0] != 0 {
                        previo.tramo(natural(&t[..12])?, natural(&t[12..])?)?;
                    }
                }
                real = Some(natural(&c[483..495])?);
                let mut sigue = c[482] != 0;
                while sigue {
                    let extra: [u8; 512] = self.fuente.tomar()?;
                    for t in extra[..504].chunks_exact(24) {
                        if t[0] != 0 {
                            previo.tramo(natural(&t[..12])?, natural(&t[12..])?)?;
                        }
                    }
                    sigue = extra[504] != 0;
                }
            }
            if tamano > u64::MAX - 511 {
                return Err(MAL);
            }
            self.relleno = (512 - tamano % 512) % 512;
            if previo.disperso_mayor == Some(1) {
                tamano -= self.mapa_1_0(&mut previo, tamano)?;
            }
            self.guardados = tamano;
            if tipo == b'D' {
                // La lista del directorio no interesa.
                return Ok(Some(e));
            }
            let disperso = tipo == b'S' || previo.disperso_tamano.is_some() || previo.disperso_mayor.is_some();
            if disperso {
                self.tamano = real.or(previo.disperso_tamano).ok_or(MAL)?;
                self.tramos = core::mem::take(&mut previo.disperso_tramos);
                let mut fin = 0;
                let mut suma = 0u64;
                for &(desde, largo) in &self.tramos {
                    let hasta = desde.checked_add(largo).ok_or(MAL)?;
                    if desde < fin || hasta > self.tamano {
                        return Err(Error::Datos("tar: tramos de un disperso fuera de orden o de rango"));
                    }
                    fin = hasta;
                    suma += largo;
                }
                if suma != self.guardados {
                    return Err(Error::Datos("tar: los tramos de un disperso no suman sus datos"));
                }
            } else {
                self.tamano = tamano;
                self.tramos.push((0, tamano));
            }
            e.tamano = self.tamano;
            return Ok(Some(e));
        }
    }

    /// El tramo de datos que sigue de la entrada: lo pone en `destino` y
    /// devuelve (posición en el archivo, bytes). Los huecos de un disperso se
    /// saltan. `None` cuando no quedan datos.
    pub fn leer_tramo(&mut self, destino: &mut [u8]) -> Result<Option<(u64, usize)>, Error> {
        while let Some(&(desde, largo)) = self.tramos.get(self.tramo) {
            if largo == 0 {
                self.tramo += 1;
                continue;
            }
            let n = largo.min(destino.len() as u64) as usize;
            if n == 0 {
                return Ok(Some((desde, 0)));
            }
            let n = self.fuente.leer(&mut destino[..n])?;
            if n == 0 {
                return Err(Error::Cortado);
            }
            self.tramos[self.tramo] = (desde + n as u64, largo - n as u64);
            self.guardados = self.guardados.saturating_sub(n as u64);
            return Ok(Some((desde, n)));
        }
        Ok(None)
    }
}

/// El contenido entero de la entrada, con los huecos en cero.
impl<L: Leer> Leer for Tar<L> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error> {
        let falta = self.tamano.saturating_sub(self.posicion);
        let mut n = falta.min(destino.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        while self.tramos.get(self.tramo).is_some_and(|t| t.1 == 0) {
            self.tramo += 1;
        }
        let siguiente = self.tramos.get(self.tramo).map_or(self.tamano, |t| t.0);
        if self.posicion < siguiente {
            n = (siguiente - self.posicion).min(n as u64) as usize;
            destino[..n].fill(0);
        } else {
            let Some((_, leidos)) = self.leer_tramo(&mut destino[..n])? else { return Err(Error::Cortado) };
            n = leidos;
        }
        self.posicion += n as u64;
        Ok(n)
    }
}
