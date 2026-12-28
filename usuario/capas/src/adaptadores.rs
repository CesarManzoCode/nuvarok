//! Todo lo que el servicio le pide a `cifrado`, `raid` y `volumenes` está
//! aquí: el resto trabaja con nodos y aparatos de bloques.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use comun::bloques::AparatoBloques;

use crate::nodos::{Base, Compartido, Ocupa, Prestado};

/// Bloques que se adelantan en cada paso de un trabajo de RAID.
const BLOQUES_POR_PASO: u64 = 256;
/// Extensiones que se mueven en cada paso de una mudanza.
const EXTENSIONES_POR_PASO: u64 = 1;

/// Lo que es un nodo.
pub enum Capa {
    Base { aparato: Rc<RefCell<Base>>, ocupa: Option<Ocupa> },
    Cifrado(Rc<RefCell<cifrado::Cifrado>>),
    /// `caidos`: los miembros que ya se sabía que fallaron.
    Conjunto { conjunto: Rc<RefCell<raid::Conjunto>>, avance: capas::Avance, trabajando: bool, caidos: usize },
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

    /// Un miembro que acaba de fallar le deja su lugar a un repuesto, si hay: eso es
    /// trabajo nuevo.
    pub fn revisar(&mut self) {
        if let Capa::Conjunto { conjunto, trabajando, caidos, .. } = self {
            let ahora = conjunto.borrow().caidos();
            *trabajando |= ahora > *caidos;
            *caidos = ahora;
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
            Capa::Conjunto { conjunto, avance, trabajando, .. } => match conjunto.borrow_mut().avanzar(BLOQUES_POR_PASO) {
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
    let caidos = c.caidos();
    Capa::Conjunto { conjunto: Rc::new(RefCell::new(c)), avance: capas::Avance::default(), trabajando, caidos }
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

/// Cómo se arma un conjunto.
#[derive(Clone, Copy)]
pub struct Armar {
    pub degradado: bool,
    pub solo_lectura: bool,
    pub forzar: bool,
}

impl Armar {
    fn opciones(self) -> raid::OpcionesArmar {
        raid::OpcionesArmar { degradado: self.degradado, forzar_sucio: self.forzar, solo_lectura: self.solo_lectura }
    }
}

pub fn armar_conjunto(miembros: Vec<Box<dyn AparatoBloques>>, como: Armar) -> Result<Capa, String> {
    raid::armar(miembros, &como.opciones()).map(|c| conjunto_nuevo(c, !como.solo_lectura)).map_err(|e| format!("armar el conjunto: {}", e))
}

// --- RAID del firmware ------------------------------------------------------------------

pub type GrupoFirmware = raid::firmware::Grupo<dyn AparatoBloques>;
pub type DiscoFirmware = raid::firmware::Disco<dyn AparatoBloques>;

/// Un disco para un grupo del firmware, que toma de él un aparato para sus
/// metadatos y otro para cada volumen.
pub fn disco_firmware(abajo: Compartido, nodo: u32, serie: String) -> DiscoFirmware {
    raid::firmware::Disco { serie, dar: Box::new(move || Prestado::nuevo(abajo.clone(), nodo)) }
}

pub fn abrir_firmware(discos: Vec<DiscoFirmware>) -> Result<GrupoFirmware, String> {
    GrupoFirmware::abrir(discos).map_err(|e| format!("leer los metadatos del firmware: {}", e))
}

fn nombre_de(v: &raid::firmware::Volumen, i: usize) -> String {
    if v.nombre.is_empty() { format!("volumen-{}", i + 1) } else { v.nombre.clone() }
}

/// Arma el volumen de ese nombre, o todos los que no lo están.
pub fn armar_firmware(g: &GrupoFirmware, cual: &str, como: Armar) -> Result<Vec<(String, Capa)>, String> {
    let hay = g.volumenes().map_err(|e| format!("{}", e))?;
    let hechos: Vec<(String, Capa)> = hay
        .iter()
        .enumerate()
        .map(|(i, v)| (i, nombre_de(v, i)))
        .filter(|(i, nombre)| if cual.is_empty() { !g.armado(*i) } else { nombre == cual })
        .map(|(i, nombre)| {
            let mut c = g.armar(i, &como.opciones()).map_err(|e| format!("armar «{}»: {}", nombre, e))?;
            for aviso in c.tomar_avisos() {
                biblioteca::eprintln!("capas: «{}»: {}", nombre, aviso);
            }
            let trabaja = !c.estado().solo_lectura;
            Ok((nombre, conjunto_nuevo(c, trabaja)))
        })
        .collect::<Result<_, String>>()?;
    match (hechos.is_empty(), cual) {
        (false, _) => Ok(hechos),
        (true, "") => Err(String::from("esos discos no tienen ningún volumen por armar")),
        (true, _) => Err(format!("esos discos no tienen un volumen «{}»", cual)),
    }
}

/// Lo que se cuenta de un grupo. `armado` da el nodo y el conjunto de un volumen, si
/// lo está.
pub fn ver_firmware(g: &GrupoFirmware, discos: Vec<u32>, armado: impl Fn(usize) -> Option<(u32, capas::Avance, raid::Estado)>) -> capas::GrupoFirmware {
    let mut visto = capas::GrupoFirmware { formato: nombre_formato(g.formato()), discos, repuestos: g.repuestos(), ..Default::default() };
    let hay = match g.volumenes() {
        Ok(v) => v,
        Err(e) => {
            visto.fallo = format!("{}", e);
            return visto;
        }
    };
    for (i, v) in hay.iter().enumerate() {
        let mut x = capas::VolumenFirmware {
            nombre: nombre_de(v, i),
            nivel: nombre_nivel(v.nivel),
            bytes: v.sectores.saturating_mul(512),
            solo_lectura: v.solo_lectura.is_some(),
            avance: capas::Avance { terminado: true, ..Default::default() },
            ..Default::default()
        };
        match armado(i) {
            Some((nodo, avance, e)) => {
                x.nodo = nodo;
                x.solo_lectura = e.solo_lectura;
                x.avance = avance;
                x.estado = String::from(match (e.degradado, e.pendiente.operacion) {
                    (_, raid::Operacion::Reconstruccion) => "rehaciendo un disco",
                    (true, _) => "degradado: le falta un disco",
                    (_, raid::Operacion::Resincronizacion) => "sincronizando",
                    (_, raid::Operacion::Comprobacion | raid::Operacion::Reparacion) => "comprobando",
                    _ => "entero",
                });
                x.lugares = e
                    .miembros
                    .iter()
                    .map(|m| {
                        let lugar = m.lugar.map_or_else(String::new, |l| format!(" en el lugar {}", l));
                        let como = match &m.estado {
                            raid::EstadoMiembro::AlDia => String::from("al día"),
                            raid::EstadoMiembro::Reconstruyendo { .. } => String::from("se rehace"),
                            raid::EstadoMiembro::Repuesto => String::from("de repuesto"),
                            raid::EstadoMiembro::Fallido { motivo } => format!("falló: {}", motivo),
                        };
                        let malos = if m.malos == 0 { String::new() } else { format!(", {} rangos malos", m.malos) };
                        format!("miembro {}{}: {}{}", m.indice, lugar, como, malos)
                    })
                    .chain(e.faltan.iter().map(|l| format!("lugar {}: vacío", l)))
                    .collect();
            }
            None => {
                let faltan = v.puestos.iter().filter(|p| !p.falta.is_empty()).count();
                x.estado = match (faltan, v.sucio) {
                    (0, false) => String::from("entero"),
                    (0, true) => String::from("por sincronizar"),
                    (n, _) => format!("le {} {} de {} discos", if n == 1 { "falta" } else { "faltan" }, n, v.puestos.len()),
                };
                x.lugares = v.puestos.iter().enumerate().filter(|(_, p)| !p.falta.is_empty()).map(|(l, p)| format!("lugar {}: {}", l, p.falta)).collect();
            }
        }
        if let Some(causa) = &v.solo_lectura {
            x.lugares.push(format!("solo se lee: {}", causa));
        }
        visto.volumenes.push(x);
    }
    visto
}

pub fn nombre_formato(f: raid::firmware::Formato) -> String {
    use raid::firmware::Formato;
    String::from(match f {
        Formato::Imsm => "Intel RST",
        Formato::Ddf => "DDF",
        Formato::Promise => "Promise/AMD",
    })
}

fn nombre_nivel(n: raid::Nivel) -> String {
    String::from(match n {
        raid::Nivel::Lineal => "seguidos",
        raid::Nivel::Raid0 => "RAID 0",
        raid::Nivel::Raid1 => "RAID 1",
        raid::Nivel::Raid10 => "RAID 10",
        raid::Nivel::Raid4 => "RAID 4",
        raid::Nivel::Raid5 => "RAID 5",
        raid::Nivel::Raid6 => "RAID 6",
    })
}

/// Junta por grupo los discos que tienen RAID del firmware. Un repuesto sin grupo
/// va con el primero de su formato.
pub fn agrupar(vistos: Vec<(u32, raid::firmware::Formato, Vec<Vec<u8>>)>) -> Vec<Vec<u32>> {
    let mut grupos: Vec<(raid::firmware::Formato, Vec<Vec<u8>>, Vec<u32>)> = Vec::new();
    let (con, sin): (Vec<_>, Vec<_>) = vistos.into_iter().partition(|v| !v.2.is_empty());
    for (disco, formato, claves) in con {
        let mut junto = (formato, claves, alloc::vec![disco]);
        // Un disco con dos volúmenes puede unir dos grupos que parecían aparte.
        let (suyos, otros): (Vec<_>, Vec<_>) = grupos.into_iter().partition(|g| g.0 == formato && g.1.iter().any(|c| junto.1.contains(c)));
        for g in suyos {
            junto.1.extend(g.1);
            junto.2.extend(g.2);
        }
        grupos = otros;
        grupos.push(junto);
    }
    for (disco, formato, _) in sin {
        match grupos.iter_mut().find(|g| g.0 == formato) {
            Some(g) => g.2.push(disco),
            None => grupos.push((formato, Vec::new(), alloc::vec![disco])),
        }
    }
    grupos
        .into_iter()
        .map(|mut g| {
            g.2.sort_unstable();
            g.2
        })
        .collect()
}

pub fn agregar_al_grupo(c: &mut raid::Conjunto, d: DiscoFirmware) -> Result<(), String> {
    c.agregar_disco(d).map_err(|e| format!("agregar el disco al grupo del firmware: {}", e))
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
