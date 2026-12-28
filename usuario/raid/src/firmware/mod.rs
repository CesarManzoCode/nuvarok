//! Los volúmenes RAID que hizo el firmware de la máquina: Intel RST (IMSM), DDF
//! de SNIA y Promise, que es también el de los chips AMD y ATI anteriores a
//! RAIDXpert2. Cada formato se lee a un `Volumen` común, que se arma como un
//! `Conjunto` (I-129).
//!
//! Los metadatos son de todos los volúmenes que comparten discos, así que los
//! tiene un `Grupo`: cada `Conjunto` le dice en qué está y él los anota en todos
//! los discos (`grupo.rs`). Se escriben como los escribe cada formato, para que el
//! firmware y otros sistemas encuentren lo que esperan.

mod ddf;
mod grupo;
mod imsm;
mod promise;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use crate::geometria::Geometria;
use crate::superbloque as sbq;
use crate::{ErrorRaid, Nivel};

pub use grupo::{Disco, Grupo};
pub(crate) use grupo::{Externo, miembro, salud};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formato {
    Imsm,
    Ddf,
    Promise,
}

/// Lo que ocupa un lugar de un volumen.
#[derive(Clone, Debug)]
pub struct Puesto {
    /// Cuál de los discos dados, si está y sirve.
    pub disco: Option<usize>,
    /// El disco está y sus datos no valen desde este sector de su parte: hay que
    /// rehacerlo.
    pub rehacer: Option<u64>,
    /// Por qué no hay ninguno.
    pub falta: String,
    /// Sector del disco donde empiezan los datos, y cuántos son.
    pub desde: u64,
    pub sectores: u64,
    /// Rangos que el firmware anotó como malos: sector del disco y cuántos.
    pub malos: Vec<(u64, u64)>,
}

#[derive(Clone, Debug)]
pub struct Volumen {
    pub formato: Formato,
    pub nombre: String,
    pub uuid: [u8; 16],
    pub nivel: Nivel,
    /// Como la dice el superbloque md.
    disposicion: u32,
    /// Sectores de franja; 0 donde no hay.
    trozo: u64,
    /// Sectores del volumen.
    pub sectores: u64,
    /// Las copias o la paridad pueden no coincidir.
    pub sucio: bool,
    pub puestos: Vec<Puesto>,
    /// Por qué no se puede escribir en él, si no se puede.
    pub solo_lectura: Option<String>,
}

impl Volumen {
    pub(crate) fn geometria(&self) -> Result<Geometria, String> {
        let areas: Vec<u64> = self.puestos.iter().map(|p| p.sectores).collect();
        let lugares = u32::try_from(areas.len()).unwrap_or(u32::MAX);
        Geometria::nueva(self.nivel, self.disposicion, self.trozo, lugares, areas.iter().copied().min().unwrap_or(0), &areas)
    }

    /// Lugares cuyos datos no se pueden usar enteros.
    pub(crate) fn vacios(&self) -> Vec<bool> {
        self.puestos.iter().map(|p| p.disco.is_none() || p.rehacer.is_some()).collect()
    }
}

/// Con cuántos de sus discos queda un volumen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Salud {
    Entera,
    Degradada,
    Perdida,
}

/// Quién ocupa un lugar de un volumen armado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Plaza {
    AlDia(usize),
    /// Hasta qué sector de su parte va rehecho.
    Rehaciendo(usize, u64),
    /// Nadie; el disco que falló, si sigue conectado.
    Fuera(Option<usize>),
}

impl Plaza {
    fn disco(self) -> Option<usize> {
        match self {
            Plaza::AlDia(d) | Plaza::Rehaciendo(d, _) => Some(d),
            Plaza::Fuera(_) => None,
        }
    }
}

/// En qué está un volumen: lo que hay que anotar en los metadatos.
#[derive(Clone, Debug)]
pub(crate) struct Situacion {
    pub plazas: Vec<Plaza>,
    /// Sector del disco donde empieza la parte de cada lugar.
    pub desde: Vec<u64>,
    /// Sectores de cada parte.
    pub dev: u64,
    pub redundante: bool,
    /// Hubo escrituras desde el último punto limpio.
    pub sucio: bool,
    /// Por dónde va la sincronización, si falta.
    pub pendiente: Option<u64>,
    /// Como está hoy y como quedará al terminar lo que se rehace.
    pub hoy: Salud,
    pub al_final: Salud,
    /// Sectores malos de cada disco.
    pub malos: Vec<(usize, Vec<(u64, u64)>)>,
}

impl Situacion {
    fn con_diferencias(&self) -> bool {
        self.redundante && (self.sucio || self.pendiente.is_some())
    }
}

/// Una escritura de metadatos. Con `aparte`, lo anterior tiene que haber llegado
/// al medio primero.
pub(crate) struct Paso {
    sector: u64,
    bytes: Vec<u8>,
    aparte: bool,
}

/// Los metadatos de un grupo de discos, en memoria. Cada formato tiene los suyos.
trait Metadatos {
    fn volumenes(&self) -> Result<Vec<Volumen>, ErrorRaid>;
    /// La cuenta de escrituras de los metadatos del volumen.
    fn generacion(&self, v: usize) -> u64;
    /// Si esa cuenta es la misma para todos los volúmenes.
    fn generacion_comun(&self) -> bool {
        true
    }
    /// Pone en memoria la situación del volumen; dice si algo cambió. `rehaciendo`
    /// dice si otro volumen rehace todavía ese disco.
    fn anotar(&mut self, v: usize, s: &Situacion, rehaciendo: &dyn Fn(usize) -> bool) -> Result<bool, ErrorRaid>;
    /// Una escritura más.
    fn subir(&mut self, v: usize);
    /// Lo que hay que escribir en el disco; nada si no le toca.
    fn pasos(&self, v: usize, disco: usize) -> Vec<Paso>;
    /// Lo que hay que escribir una vez antes de cambiar datos del volumen.
    fn antes(&self, _v: usize, _disco: usize) -> Vec<Paso> {
        Vec::new()
    }
    /// Los discos que esperan de repuesto.
    fn repuestos(&self) -> Vec<usize>;
    /// Un disco libre con sitio para una parte del volumen, y dónde. Solo valen los
    /// que `sirve` admite.
    fn repuesto(&self, v: usize, dev: u64, sirve: &dyn Fn(usize) -> bool) -> Option<(usize, u64)>;
    /// Suma como repuesto un disco sin metadatos, que será el número `disco`. Lo
    /// que devuelve se escribe en él.
    fn agregar(&mut self, disco: usize, serie: &str, sectores: u64) -> Result<Vec<Paso>, ErrorRaid>;
    /// Sector y largo del sitio para el registro de regiones sucias.
    fn lugar_mapa(&self, _v: usize, _disco: usize) -> Option<(u64, u64)> {
        None
    }
    /// El registro es parte del formato y su identificador es el que ya tenga.
    fn mapa_del_formato(&self, _v: usize) -> bool {
        false
    }
    /// Cuántos rangos malos puede anotar cada disco.
    fn tope_malos(&self, _v: usize) -> usize {
        0
    }
}

/// Poner enteros en una imagen; fuera de ella no hacen nada.
fn poner(b: &mut [u8], en: usize, v: &[u8]) {
    if let Some(d) = b.get_mut(en..en.saturating_add(v.len())) {
        d.copy_from_slice(v);
    }
}

fn poner32(b: &mut [u8], en: usize, v: u32) {
    poner(b, en, &v.to_le_bytes());
}

/// El azar que llevan los identificadores nuevos.
fn azar<const N: usize>() -> Result<[u8; N], ErrorRaid> {
    let mut b = [0u8; N];
    crate::armado::azar(&mut b)?;
    Ok(b)
}

/// Lee `cuantos` sectores desde `sector`, que van alineados al bloque.
fn leer<D: AparatoBloques + ?Sized>(ap: &mut D, disco: usize, sector: u64, cuantos: usize) -> Result<Vec<u8>, ErrorRaid> {
    let mut b = vec![0u8; cuantos * 512];
    sbq::leer_sectores(ap, sector, &mut b).map_err(|causa| ErrorRaid::Miembro { miembro: disco, sector, operacion: "leer los metadatos", causa })?;
    Ok(b)
}

fn mal(disco: usize, causa: String) -> ErrorRaid {
    ErrorRaid::Superbloque { miembro: disco, causa }
}

/// Enteros de una imagen que ya se sabe que alcanza. Fuera de ella dan cero.
struct Campos<'a>(&'a [u8]);

impl Campos<'_> {
    fn bytes<const N: usize>(&self, en: usize) -> [u8; N] {
        self.0.get(en..en.saturating_add(N)).and_then(|b| b.try_into().ok()).unwrap_or([0; N])
    }
    fn u8(&self, en: usize) -> u8 {
        self.bytes::<1>(en)[0]
    }
    fn u16(&self, en: usize) -> u16 {
        u16::from_le_bytes(self.bytes(en))
    }
    fn u32(&self, en: usize) -> u32 {
        u32::from_le_bytes(self.bytes(en))
    }
    fn u64(&self, en: usize) -> u64 {
        u64::from_le_bytes(self.bytes(en))
    }
    fn b16(&self, en: usize) -> u16 {
        u16::from_be_bytes(self.bytes(en))
    }
    fn b32(&self, en: usize) -> u32 {
        u32::from_be_bytes(self.bytes(en))
    }
    fn b64(&self, en: usize) -> u64 {
        u64::from_be_bytes(self.bytes(en))
    }
    /// Los dos medios que IMSM guarda separados.
    fn partido(&self, bajo: usize, alto: usize) -> u64 {
        u64::from(self.u32(bajo)) | u64::from(self.u32(alto)) << 32
    }
    fn texto(&self, en: usize, largo: usize) -> String {
        let b = self.0.get(en..en.saturating_add(largo)).unwrap_or(&[]);
        let fin = b.iter().position(|c| *c == 0).unwrap_or(b.len());
        String::from(String::from_utf8_lossy(&b[..fin]).trim())
    }
}

/// Qué formato tiene el disco, si alguno.
pub fn reconocer<D: AparatoBloques + ?Sized>(ap: &mut D) -> Result<Option<Formato>, ErrorRaid> {
    sbq::comprobar_aparato(ap, 0)?;
    Ok(if imsm::reconocer(ap)? {
        Some(Formato::Imsm)
    } else if ddf::reconocer(ap)? {
        Some(Formato::Ddf)
    } else if promise::reconocer(ap)? {
        Some(Formato::Promise)
    } else {
        None
    })
}

/// De qué grupo es un disco: los que comparten alguna clave van juntos. Sin
/// ninguna, es un repuesto que sirve a cualquiera de su formato.
pub fn claves<D: AparatoBloques + ?Sized>(ap: &mut D) -> Result<Option<(Formato, Vec<Vec<u8>>)>, ErrorRaid> {
    let Some(formato) = reconocer(ap)? else { return Ok(None) };
    let claves = match formato {
        Formato::Imsm => imsm::claves(ap)?,
        Formato::Ddf => ddf::claves(ap)?,
        Formato::Promise => promise::claves(ap)?,
    };
    Ok(Some((formato, claves)))
}

/// Ningún volumen se sale de su disco ni pisa a otro.
fn comprobar_lugares(totales: &[u64], hay: &[Volumen]) -> Result<(), ErrorRaid> {
    let mut usados: Vec<(usize, u64, u64)> = Vec::new();
    for v in hay {
        for p in &v.puestos {
            let Some(disco) = p.disco else { continue };
            let total = totales.get(disco).copied().unwrap_or(0);
            let Some(fin) = p.desde.checked_add(p.sectores).filter(|f| *f <= total) else {
                return Err(mal(disco, format!("«{}» ocupa {} sectores desde el {} y el disco tiene {}", v.nombre, p.sectores, p.desde, total)));
            };
            if usados.iter().any(|&(d, a, b)| d == disco && p.desde < b && a < fin) {
                return Err(mal(disco, format!("«{}» pisa a otro volumen, o el disco ocupa dos lugares", v.nombre)));
            }
            usados.push((disco, p.desde, fin));
        }
    }
    Ok(())
}
