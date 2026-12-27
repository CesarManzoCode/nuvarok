//! Todo lo que el servicio le pide a `cifrado`, `raid` y `volumenes` está
//! aquí: el resto trabaja con nodos y aparatos de bloques.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use comun::bloques::AparatoBloques;

use crate::nodos::{Base, Compartido, Ocupa};

/// Bloques que se adelantan en cada paso de un trabajo de RAID.
const BLOQUES_POR_PASO: u64 = 256;
/// Extensiones que se mueven en cada paso de una mudanza.
const EXTENSIONES_POR_PASO: u64 = 1;

/// Lo que es un nodo.
pub enum Capa {
    Base { aparato: Rc<RefCell<Base>>, ocupa: Option<Ocupa> },
    Cifrado(Rc<RefCell<cifrado::Cifrado>>),
    Conjunto { conjunto: Rc<RefCell<raid::Conjunto>>, avance: capas::Avance, trabajando: bool },
    Grupo { grupo: volumenes::Grupo, mudanza: Option<String>, avance: capas::Avance },
    Volumen(Rc<RefCell<volumenes::Volumen>>),
}

impl Capa {
    /// El aparato de bloques del nodo; un grupo no lo es.
    pub fn aparato(&self) -> Option<Compartido> {
        match self {
            Capa::Base { aparato, .. } => Some(aparato.clone() as Compartido),
            Capa::Cifrado(c) => Some(c.clone() as Compartido),
            Capa::Conjunto { conjunto, .. } => Some(conjunto.clone() as Compartido),
            Capa::Volumen(v) => Some(v.clone() as Compartido),
            Capa::Grupo { .. } => None,
        }
    }

    pub fn hay_trabajo(&self) -> bool {
        match self {
            Capa::Conjunto { trabajando, .. } => *trabajando,
            Capa::Grupo { mudanza, .. } => mudanza.is_some(),
            _ => false,
        }
    }

    /// Un paso del trabajo pendiente; si falla, se deja de intentar.
    pub fn paso(&mut self) -> Result<(), String> {
        match self {
            Capa::Conjunto { conjunto, avance, trabajando } => match conjunto.borrow_mut().avanzar(BLOQUES_POR_PASO) {
                Ok(a) => {
                    *avance = capas::Avance { hecho: a.hecho, total: a.total, terminado: a.terminado };
                    *trabajando = !a.terminado;
                    Ok(())
                }
                Err(e) => {
                    *trabajando = false;
                    Err(format!("el trabajo del conjunto se detuvo en {} de {}: {}", avance.hecho, avance.total, e))
                }
            },
            Capa::Grupo { grupo, mudanza, avance } => {
                let Some(fisico) = mudanza.clone() else { return Ok(()) };
                match grupo.mover_extensiones(&fisico, EXTENSIONES_POR_PASO) {
                    Ok(a) => {
                        *avance = capas::Avance { hecho: a.hecho, total: a.total, terminado: a.terminado };
                        if a.terminado {
                            *mudanza = None;
                        }
                        Ok(())
                    }
                    Err(e) => {
                        *mudanza = None;
                        Err(format!("la mudanza de extensiones de {} se detuvo: {}", fisico, e))
                    }
                }
            }
            _ => Ok(()),
        }
    }

    /// El último fallo completo que la capa guarda, si guarda alguno.
    pub fn ultimo_fallo(&self) -> Option<String> {
        match self {
            Capa::Base { aparato, .. } => Some(aparato.borrow().ultimo_fallo.borrow().clone()).filter(|t| !t.is_empty()),
            Capa::Conjunto { conjunto, .. } => conjunto.borrow().ultimo_error().map(|e| format!("{}", e)),
            Capa::Volumen(v) => v.borrow().ultimo_error().map(|e| format!("{}", e)),
            Capa::Cifrado(_) | Capa::Grupo { .. } => None,
        }
    }

    /// Lo que la capa dice de sí (para el árbol).
    pub fn detalle(&self) -> String {
        match self {
            Capa::Base { aparato, .. } => aparato.borrow().ultimo_fallo.borrow().clone(),
            Capa::Cifrado(c) => match c.borrow().informacion() {
                Ok(i) => format!("{:?}", i),
                Err(e) => format!("sin información: {}", e),
            },
            Capa::Conjunto { conjunto, .. } => format!("{:?}", conjunto.borrow().estado()),
            Capa::Grupo { grupo, .. } => format!("{:?}; volúmenes: {:?}", grupo.informacion(), grupo.volumenes()),
            Capa::Volumen(_) => String::new(),
        }
    }
}

// --- Reconocer --------------------------------------------------------------------------

/// Qué hay en el aparato: `capas::contenido::*` y su descripción.
pub fn reconocer(ap: &mut dyn AparatoBloques) -> (u32, String) {
    use capas::contenido;
    let mut fallos = String::new();
    match cifrado::reconocer(ap) {
        Ok(Some(i)) => return (contenido::CIFRADO, format!("{:?}", i)),
        Ok(None) => {}
        Err(e) => fallos = format!("{} [cifrado: {}]", fallos, e),
    }
    match raid::reconocer(ap) {
        Ok(Some(i)) => return (contenido::MIEMBRO_RAID, format!("{:?}", i)),
        Ok(None) => {}
        Err(e) => fallos = format!("{} [raid: {}]", fallos, e),
    }
    match raid::firmware::reconocer(ap) {
        Ok(Some(f)) => return (contenido::RAID_FIRMWARE, format!("{:?}", f)),
        Ok(None) => {}
        Err(e) => fallos = format!("{} [raid por firmware: {}]", fallos, e),
    }
    match volumenes::reconocer(ap) {
        Ok(Some(i)) => return (contenido::FISICO_LVM, format!("{:?}", i)),
        Ok(None) => {}
        Err(e) => fallos = format!("{} [volúmenes: {}]", fallos, e),
    }
    (contenido::NADA, fallos)
}

// --- Cifrado ----------------------------------------------------------------------------

pub fn formatear(ap: &mut dyn AparatoBloques, clave: &[u8], p: &capas::OpcionesCifrado) -> Result<(), String> {
    let mut o = cifrado::Opciones::default();
    if p.sector != 0 {
        o.sector = p.sector;
    }
    if p.memoria_kib != 0 {
        o.memoria_kib = p.memoria_kib;
    }
    if p.pasadas != 0 {
        o.pasadas = p.pasadas;
    }
    if p.carriles != 0 {
        o.carriles = p.carriles;
    }
    if p.datos_kib != 0 {
        o.desplazamiento_datos = u64::from(p.datos_kib) * 1024;
    }
    cifrado::formatear(ap, clave, &o).map_err(|e| format!("formatear: {}", e))
}

pub fn abrir_cifrado(abajo: Box<dyn AparatoBloques>, clave: &[u8], solo_lectura: bool) -> Result<Capa, String> {
    match cifrado::abrir(abajo, clave, solo_lectura) {
        Ok(c) => Ok(Capa::Cifrado(Rc::new(RefCell::new(c)))),
        Err((_, e)) => Err(format!("abrir el cifrado: {}", e)),
    }
}

/// Qué se hace con las claves de un cifrado abierto.
pub enum Claves<'a> {
    Agregar(&'a [u8], &'a [u8]),
    Quitar(&'a [u8]),
    Cambiar(&'a [u8], &'a [u8]),
}

pub fn claves(c: &mut cifrado::Cifrado, que: Claves<'_>) -> Result<(), String> {
    match que {
        Claves::Agregar(a, b) => c.agregar_clave(a, b).map(|_| ()).map_err(|e| format!("agregar la clave: {}", e)),
        Claves::Quitar(a) => c.quitar_clave(a).map(|_| ()).map_err(|e| format!("quitar la clave: {}", e)),
        Claves::Cambiar(a, b) => c.cambiar_clave(a, b).map(|_| ()).map_err(|e| format!("cambiar la clave: {}", e)),
    }
}

/// Borra las claves de memoria y suelta el aparato.
pub fn cerrar_cifrado(c: cifrado::Cifrado) {
    drop(c.cerrar());
}

// --- RAID -------------------------------------------------------------------------------

fn conjunto_nuevo(c: raid::Conjunto, trabajando: bool) -> Capa {
    Capa::Conjunto { conjunto: Rc::new(RefCell::new(c)), avance: capas::Avance::default(), trabajando }
}

pub fn crear_conjunto(
    nombre: &str,
    nivel: u32,
    trozo: u32,
    miembros: Vec<Box<dyn AparatoBloques>>,
    repuestos: Vec<Box<dyn AparatoBloques>>,
) -> Result<Capa, String> {
    use capas::nivel as n;
    let mut o = raid::Opciones::default();
    o.nombre = String::from(nombre);
    o.nivel = match nivel {
        n::LINEAL => raid::Nivel::Lineal,
        n::RAID0 => raid::Nivel::Raid0,
        n::RAID1 => raid::Nivel::Raid1,
        n::RAID4 => raid::Nivel::Raid4,
        n::RAID5 => raid::Nivel::Raid5,
        n::RAID6 => raid::Nivel::Raid6,
        n::RAID10 => raid::Nivel::Raid10,
        otro => return Err(format!("no existe el nivel de RAID {}", otro)),
    };
    if trozo != 0 {
        o.trozo = trozo;
    }
    raid::crear(miembros, repuestos, &o).map(|c| conjunto_nuevo(c, true)).map_err(|e| format!("crear el conjunto: {}", e))
}

pub fn armar_conjunto(miembros: Vec<Box<dyn AparatoBloques>>, degradado: bool, solo_lectura: bool) -> Result<Capa, String> {
    let mut o = raid::OpcionesArmar::default();
    o.degradado = degradado;
    o.solo_lectura = solo_lectura;
    raid::armar(miembros, &o).map(|c| conjunto_nuevo(c, !solo_lectura)).map_err(|e| format!("armar el conjunto: {}", e))
}

/// Los volúmenes que hizo el firmware en unos discos, con su nombre. `prestar` da
/// el aparato de un disco: cada volumen recibe el suyo, y no se pisan.
pub fn armar_firmware(
    series: Vec<String>,
    prestar: impl Fn(usize) -> Box<dyn AparatoBloques>,
    degradado: bool,
    solo_lectura: bool,
) -> Result<Vec<(String, Capa)>, String> {
    let mut discos: Vec<raid::firmware::Disco<dyn AparatoBloques>> =
        series.into_iter().enumerate().map(|(i, serie)| raid::firmware::Disco { ap: prestar(i), serie }).collect();
    let hay = raid::firmware::volumenes(&mut discos).map_err(|e| format!("leer los metadatos del firmware: {}", e))?;
    if hay.is_empty() {
        return Err(String::from("los discos son del RAID del firmware y no tienen ningún volumen"));
    }
    let o = raid::OpcionesArmar { degradado, solo_lectura, ..Default::default() };
    hay.iter()
        .map(|v| {
            let c = raid::firmware::armar(v, |i| Ok(prestar(i)), &o).map_err(|e| format!("armar «{}»: {}", v.nombre, e))?;
            Ok((v.nombre.clone(), conjunto_nuevo(c, false)))
        })
        .collect()
}

pub fn marcar_fallido(c: &mut raid::Conjunto, i: u32) -> Result<(), String> {
    c.marcar_fallido(i as usize).map_err(|e| format!("marcar fallido el miembro {}: {}", i, e))
}

pub fn quitar_miembro(c: &mut raid::Conjunto, i: u32) -> Result<Box<dyn AparatoBloques>, String> {
    c.quitar(i as usize).map_err(|e| format!("quitar el miembro {}: {}", i, e))
}

pub fn agregar_miembro(c: &mut raid::Conjunto, a: Box<dyn AparatoBloques>) -> Result<(), String> {
    c.agregar(a).map(|_| ()).map_err(|e| format!("agregar al conjunto: {}", e))
}

pub fn comprobar(c: &mut raid::Conjunto, reparar: bool) -> Result<(), String> {
    c.comprobar(reparar).map(|_| ()).map_err(|e| format!("comprobar el conjunto: {}", e))
}

pub fn crecer(c: &mut raid::Conjunto, nuevos: Vec<Box<dyn AparatoBloques>>) -> Result<(), String> {
    c.crecer(nuevos).map(|_| ()).map_err(|e| format!("crecer el conjunto: {}", e))
}

/// Deja el conjunto detenido (lo anota limpio en sus miembros).
pub fn detener(c: raid::Conjunto) {
    drop(c.detener());
}

// --- Volúmenes --------------------------------------------------------------------------

fn grupo_nuevo(grupo: volumenes::Grupo) -> Capa {
    Capa::Grupo { grupo, mudanza: None, avance: capas::Avance::default() }
}

pub fn crear_grupo(nombre: &str, extension_kib: u32, fisicos: Vec<Box<dyn AparatoBloques>>) -> Result<Capa, String> {
    let mut o = volumenes::Opciones::default();
    if extension_kib != 0 {
        o.extension = u64::from(extension_kib) * 1024;
    }
    volumenes::Grupo::crear(nombre, fisicos, &o)
        .map(grupo_nuevo)
        .map_err(|e| format!("crear el grupo {}: {}", nombre, e))
}

pub fn abrir_grupo(fisicos: Vec<Box<dyn AparatoBloques>>, parcial: bool, solo_lectura: bool) -> Result<Capa, String> {
    let mut o = volumenes::OpcionesAbrir::default();
    o.parcial = parcial;
    o.solo_lectura = solo_lectura;
    volumenes::Grupo::abrir(fisicos, &o).map(grupo_nuevo).map_err(|e| format!("abrir el grupo: {}", e))
}

pub fn agregar_fisico(g: &volumenes::Grupo, a: Box<dyn AparatoBloques>) -> Result<(), String> {
    g.agregar_fisico(a).map(|_| ()).map_err(|e| format!("agregar el volumen físico: {}", e))
}

/// El nombre con que el grupo conoce al físico que está en el nodo `nodo`.
pub fn fisico_de(g: &volumenes::Grupo, nodo: u32) -> Result<String, String> {
    g.informacion()
        .fisicos
        .iter()
        .find(|f| f.identidad.and_then(|i| crate::nodos::nodo_de_identidad(i)) == Some(nodo))
        .map(|f| f.nombre.clone())
        .ok_or_else(|| format!("el nodo {} no es un volumen físico de este grupo", nodo))
}

pub fn quitar_fisico(g: &volumenes::Grupo, fisico: &str) -> Result<(), String> {
    g.quitar_fisico(fisico).map(|_| ()).map_err(|e| format!("quitar el volumen físico {}: {}", fisico, e))
}

pub fn crear_volumen(g: &volumenes::Grupo, nombre: &str, bytes: u64, tipo: capas::TipoVolumen) -> Result<(), String> {
    use capas::TipoVolumen as T;
    let tipo = match tipo {
        T::Lineal => volumenes::Tipo::Lineal,
        T::Franjas { franjas, trozo } => volumenes::Tipo::Franjas { franjas, trozo },
        T::Espejo { copias } => volumenes::Tipo::Espejo { copias },
        T::Delgado => volumenes::Tipo::Delgado,
        T::DelgadoEn { deposito } => volumenes::Tipo::DelgadoEn { deposito },
        T::Deposito { bytes_bloque } => volumenes::Tipo::Deposito { bytes_bloque: u64::from(bytes_bloque) },
        T::EspejoSinDiario { copias } => volumenes::Tipo::EspejoSinDiario { copias },
    };
    g.crear_volumen(nombre, bytes, tipo).map(|_| ()).map_err(|e| format!("crear el volumen {}: {}", nombre, e))
}

pub fn borrar_volumen(g: &volumenes::Grupo, nombre: &str) -> Result<(), String> {
    g.borrar_volumen(nombre).map(|_| ()).map_err(|e| format!("borrar el volumen {}: {}", nombre, e))
}

pub fn renombrar(g: &volumenes::Grupo, nombre: &str, nuevo: &str) -> Result<(), String> {
    g.renombrar(nombre, nuevo).map(|_| ()).map_err(|e| format!("renombrar {} a {}: {}", nombre, nuevo, e))
}

pub fn redimensionar(g: &volumenes::Grupo, nombre: &str, bytes: u64) -> Result<(), String> {
    g.redimensionar(nombre, bytes).map(|_| ()).map_err(|e| format!("redimensionar {}: {}", nombre, e))
}

pub fn instantanea(g: &volumenes::Grupo, origen: &str, nombre: &str, bytes: u64) -> Result<(), String> {
    g.instantanea(origen, nombre, bytes).map(|_| ()).map_err(|e| format!("instantánea {} de {}: {}", nombre, origen, e))
}

pub fn unir(g: &volumenes::Grupo, nombre: &str) -> Result<(), String> {
    g.unir_instantanea(nombre).map(|_| ()).map_err(|e| format!("unir la instantánea {}: {}", nombre, e))
}

pub fn abrir_volumen(g: &volumenes::Grupo, nombre: &str, solo_lectura: bool) -> Result<Capa, String> {
    g.abrir_volumen(nombre, solo_lectura)
        .map(|v| Capa::Volumen(Rc::new(RefCell::new(v))))
        .map_err(|e| format!("abrir el volumen {}: {}", nombre, e))
}

pub fn cerrar_grupo(g: volumenes::Grupo) -> Result<(), String> {
    g.cerrar().map_err(|e| format!("cerrar el grupo: {}", e))
}
