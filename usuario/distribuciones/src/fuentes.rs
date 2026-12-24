//! Lo que las recetas piden a `usuario/paquetes` (TLS, OpenPGP, descompresores
//! y lectores de tar y ar) y los atributos extendidos de `archivos`, con los
//! tipos de este programa. Es el único archivo que toca esas dos piezas.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use archivos::Cliente;
use biblioteca as nv;
use nv::sinc::Mutex;
use paquetes::openpgp::{Huella, Llavero};
use paquetes::{Error, Leer, ar::Ar, entrada, gzip::Gzip, tar::Tar, tls as capa, x509::Raices, xz::Xz, zstd::Zstd};

use crate::catalogo::Clave;

pub type R<T> = Result<T, String>;

/// Bytes que se leen en trozos; `Ok(0)` es el final.
pub trait Flujo {
    fn leer(&mut self, destino: &mut [u8]) -> R<usize>;
}

/// Llena `destino` salvo al final del flujo; cuántos bytes puso. Los flujos
/// entregan de a pocos (un registro TLS, el resto de un búfer) y cada trozo
/// suelto sería una petición aparte a `archivos`.
pub fn llenar<F: Flujo + ?Sized>(de: &mut F, destino: &mut [u8]) -> R<usize> {
    let mut hay = 0;
    while hay < destino.len() {
        let n = de.leer(&mut destino[hay..])?;
        if n == 0 {
            break;
        }
        hay += n;
    }
    Ok(hay)
}

/// Una conexión: se lee y se escribe.
pub trait Transporte: Flujo {
    fn escribir_todo(&mut self, datos: &[u8]) -> R<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compresion {
    Gzip,
    Xz,
    Zstd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tipo {
    #[default]
    Archivo,
    Directorio,
    Simbolico,
    /// Otro nombre de `enlace`, una ruta del mismo archivador.
    Duro,
    /// Aparatos y tuberías.
    Especial,
}

/// Una entrada de un archivador.
#[derive(Clone, Debug, Default)]
pub struct Entrada {
    pub ruta: String,
    pub tipo: Tipo,
    /// Permisos con setuid, setgid y pegajoso.
    pub modo: u16,
    pub uid: u32,
    pub gid: u32,
    pub tamano: u64,
    /// Segundos y nanosegundos desde 1970.
    pub modificado: (i64, u32),
    /// Destino de un enlace.
    pub enlace: String,
    /// Atributos extendidos (`security.capability`…).
    pub atributos: Vec<(String, Vec<u8>)>,
}

/// Un tar o un ar leído en orden.
pub trait Archivador: Flujo {
    /// La entrada siguiente; `leer` da después sus datos.
    fn siguiente(&mut self) -> R<Option<Entrada>>;
}

/// El texto de un fallo de abajo, que por `Leer` solo viaja como un número.
type Causa = Arc<Mutex<String>>;

const FALLO_DE_ABAJO: i64 = -1;

/// Un `Flujo` de aquí como fuente de `paquetes`.
struct Fuente<'a> {
    de: Box<dyn Flujo + 'a>,
    causa: Causa,
}

impl Leer for Fuente<'_> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error> {
        self.de.leer(destino).map_err(|t| {
            *self.causa.tomar() = t;
            Error::Entrada(FALLO_DE_ABAJO)
        })
    }
}

fn texto(e: Error, causa: &Causa) -> String {
    let abajo = causa.tomar();
    if matches!(e, Error::Entrada(_)) && !abajo.is_empty() { abajo.clone() } else { format!("{}", e) }
}

struct Plano<'a, L: Leer + 'a> {
    de: L,
    causa: Causa,
    _vida: core::marker::PhantomData<&'a ()>,
}

impl<L: Leer> Flujo for Plano<'_, L> {
    fn leer(&mut self, destino: &mut [u8]) -> R<usize> {
        self.de.leer(destino).map_err(|e| texto(e, &self.causa))
    }
}

fn fuente<'a>(de: Box<dyn Flujo + 'a>) -> (Fuente<'a>, Causa) {
    let causa: Causa = Arc::new(Mutex::new(String::new()));
    (Fuente { de, causa: causa.clone() }, causa)
}

fn plano<'a, L: Leer + 'a>(de: L, causa: Causa) -> Box<dyn Flujo + 'a> {
    Box::new(Plano { de, causa, _vida: core::marker::PhantomData })
}

pub fn descomprimir<'a>(como: Compresion, origen: Box<dyn Flujo + 'a>) -> R<Box<dyn Flujo + 'a>> {
    let (f, causa) = fuente(origen);
    Ok(match como {
        Compresion::Gzip => plano(Gzip::nuevo(f), causa),
        Compresion::Xz => plano(Xz::nuevo(f), causa),
        Compresion::Zstd => plano(Zstd::nuevo(f), causa),
    })
}

struct LectorTar<'a> {
    tar: Tar<Fuente<'a>>,
    causa: Causa,
}

impl Flujo for LectorTar<'_> {
    fn leer(&mut self, destino: &mut [u8]) -> R<usize> {
        Leer::leer(&mut self.tar, destino).map_err(|e| texto(e, &self.causa))
    }
}

fn utf8(b: Vec<u8>) -> R<String> {
    String::from_utf8(b).map_err(|_| String::from("el archivador trae un nombre que no es UTF-8"))
}

impl Archivador for LectorTar<'_> {
    fn siguiente(&mut self) -> R<Option<Entrada>> {
        let Some(e) = self.tar.siguiente().map_err(|x| texto(x, &self.causa))? else { return Ok(None) };
        let tipo = match e.tipo {
            entrada::Tipo::Archivo => Tipo::Archivo,
            entrada::Tipo::Directorio => Tipo::Directorio,
            entrada::Tipo::EnlaceDuro => Tipo::Duro,
            entrada::Tipo::Simbolico => Tipo::Simbolico,
            entrada::Tipo::Caracter | entrada::Tipo::Bloque | entrada::Tipo::Tuberia | entrada::Tipo::Enchufe => Tipo::Especial,
        };
        let numero = |n: u64| u32::try_from(n).map_err(|_| String::from("el archivador trae un dueño fuera de rango"));
        let mut atributos = Vec::new();
        for (nombre, valor) in e.atributos {
            atributos.push((utf8(nombre)?, valor));
        }
        Ok(Some(Entrada {
            ruta: utf8(e.ruta)?,
            tipo,
            modo: (e.modo & 0o7777) as u16,
            uid: numero(e.uid)?,
            gid: numero(e.gid)?,
            tamano: e.tamano,
            modificado: (e.modificado.segundos, e.modificado.nanosegundos),
            enlace: utf8(e.destino)?,
            atributos,
        }))
    }
}

pub fn tar<'a>(origen: Box<dyn Flujo + 'a>) -> R<Box<dyn Archivador + 'a>> {
    let (f, causa) = fuente(origen);
    Ok(Box::new(LectorTar { tar: Tar::nuevo(f), causa }))
}

struct LectorAr<'a> {
    ar: Ar<Fuente<'a>>,
    causa: Causa,
}

impl Flujo for LectorAr<'_> {
    fn leer(&mut self, destino: &mut [u8]) -> R<usize> {
        Leer::leer(&mut self.ar, destino).map_err(|e| texto(e, &self.causa))
    }
}

impl Archivador for LectorAr<'_> {
    fn siguiente(&mut self) -> R<Option<Entrada>> {
        let Some(m) = self.ar.siguiente().map_err(|x| texto(x, &self.causa))? else { return Ok(None) };
        Ok(Some(Entrada { ruta: utf8(m.nombre)?, tamano: m.tamano, ..Entrada::default() }))
    }
}

pub fn ar<'a>(origen: Box<dyn Flujo + 'a>) -> R<Box<dyn Archivador + 'a>> {
    let (f, causa) = fuente(origen);
    Ok(Box::new(LectorAr { ar: Ar::nuevo(f), causa }))
}

/// Un llavero con solo las claves dadas, fiado de sus huellas fijadas.
fn llavero(claves: &[Clave]) -> R<Llavero> {
    let mala = |e: &dyn core::fmt::Display| format!("una clave del programa no se puede usar: {}", e);
    let (primera, resto) = claves.split_first().ok_or_else(|| mala(&"no hay ninguna"))?;
    let mut l = Llavero::leer(primera.datos).map_err(|e| mala(&e))?;
    for c in resto {
        l.agregar(c.datos).map_err(|e| mala(&e))?;
    }
    let mut huellas = Vec::new();
    for c in claves {
        huellas.push(Huella::de_hex(c.huella).ok_or_else(|| mala(&"huella mal escrita"))?);
    }
    l.fijar(&huellas);
    Ok(l)
}

/// Comprueba la firma suelta `firma` de `datos` con alguna de `claves`, cuya
/// huella tiene que ser la fijada. `ahora` en segundos desde 1970.
pub fn verificar_firma(claves: &[Clave], datos: &mut dyn Flujo, firma: &[u8], ahora: u64) -> R<()> {
    struct Prestado<'a>(&'a mut dyn Flujo);
    impl Flujo for Prestado<'_> {
        fn leer(&mut self, destino: &mut [u8]) -> R<usize> {
            self.0.leer(destino)
        }
    }
    let (mut f, causa) = fuente(Box::new(Prestado(datos)));
    llavero(claves)?.verificar_flujo(&mut f, firma, ahora).map(drop).map_err(|m| {
        let abajo = causa.tomar();
        if abajo.is_empty() { format!("{}", m) } else { abajo.clone() }
    })
}

/// Comprueba un mensaje firmado en claro (`InRelease`) y devuelve lo firmado.
pub fn verificar_en_claro(claves: &[Clave], mensaje: &[u8], ahora: u64) -> R<Vec<u8>> {
    llavero(claves)?.verificar_claro(mensaje, ahora).map(|(t, _)| t).map_err(|m| format!("{}", m))
}

/// La conexión de abajo vista por TLS.
struct Debajo {
    de: Box<dyn Transporte>,
    causa: Causa,
}

impl paquetes::Transporte for Debajo {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, i64> {
        self.de.leer(destino).map_err(|t| {
            *self.causa.tomar() = t;
            FALLO_DE_ABAJO
        })
    }

    fn escribir(&mut self, datos: &[u8]) -> Result<usize, i64> {
        self.de.escribir_todo(datos).map(|()| datos.len()).map_err(|t| {
            *self.causa.tomar() = t;
            FALLO_DE_ABAJO
        })
    }
}

struct Cifrada {
    conexion: capa::Conexion<Debajo>,
    causa: Causa,
}

fn texto_tls(e: capa::ErrorTls, causa: &Causa) -> String {
    let abajo = causa.tomar();
    if matches!(e, capa::ErrorTls::Transporte(_)) && !abajo.is_empty() { abajo.clone() } else { format!("{}", e) }
}

impl Flujo for Cifrada {
    fn leer(&mut self, destino: &mut [u8]) -> R<usize> {
        self.conexion.recibir(destino).map_err(|e| texto_tls(e, &self.causa))
    }
}

impl Transporte for Cifrada {
    fn escribir_todo(&mut self, datos: &[u8]) -> R<()> {
        self.conexion.mandar(datos).map_err(|e| texto_tls(e, &self.causa))
    }
}

/// TLS sobre `transporte`, comprobando la cadena contra `raices` (PEM), el
/// nombre del servidor y las fechas.
pub fn tls(transporte: Box<dyn Transporte>, servidor: &str, raices: &[u8], ahora: u64) -> R<Box<dyn Transporte>> {
    let mut confianza = Raices::nuevas();
    if confianza.agregar_pem(raices) == 0 {
        return Err(String::from("no hay ninguna raíz de confianza"));
    }
    let mut semilla = [0u8; 32];
    nv::llamada::azar_obtener(&mut semilla).map_err(|e| format!("sin azar: {}", e.nombre()))?;
    let causa: Causa = Arc::new(Mutex::new(String::new()));
    let debajo = Debajo { de: transporte, causa: causa.clone() };
    let config = capa::Config { nombre: servidor, raices: &confianza, ahora, semilla };
    let conexion = capa::Conexion::conectar(debajo, &config).map_err(|e| texto_tls(e, &causa))?;
    Ok(Box::new(Cifrada { conexion, causa }))
}

/// Pone un atributo extendido en `ruta`.
pub fn poner_atributo(archivos: &Cliente, ruta: &str, nombre: &str, valor: &[u8]) -> R<()> {
    archivos
        .fijar_extendido(0, ruta.as_bytes(), nombre.as_bytes(), Some(valor), 0)
        .map(drop)
        .map_err(|e| format!("{}", e))
}
