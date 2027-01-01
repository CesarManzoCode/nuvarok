//! Archivos del disco, por el servicio `archivos`: los nodos ([`Real`]), lo
//! abierto ([`RealAbierto`]) y los mapeos.
//!
//! Un nodo se nombra por su ruta en Nuvarok y, si está abierto o es un punto de
//! partida, además por el número de un archivo abierto en el servicio, que
//! sigue valiendo aunque lo renombren o le quiten el nombre. Lo que se encuentra
//! desde un directorio abierto se nombra por él y lo que hay que bajar.
//!
//! Los permisos los comprueba el servicio con la conexión de quien pide
//! (`Credenciales::archivos`). El disco lo cambian a la vez otros programas de Nuvarok:
//! lo que se guarda entre llamadas (atributos de lo abierto y lo leído de a poco) lleva la
//! versión con que el servicio lo dio, y solo vale mientras siga en ella.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec;
use alloc::vec::Vec;
use core::any::Any;
use core::mem::ManuallyDrop;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use archivos::Cliente;
use archivos::cliente::Resuelto;
use archivos::versiones::Version;
use archivos::protocolo::{ErrorServicio, MAX_DATOS, abrir, cambiar, enlazar, extendido, renombrar, resolver};
use biblioteca as nv;
use comun::archivos::{Atributos, CambioTramo, Cambios, ErrorArchivos, Permisos, Tiempo, TipoNodo};
use nv::Memoria;
use nv::interfaz::mapeo;
use nv::sinc::Mutex;

use super::banderas;
use super::rutas::{Par, debajo_de, trasladar};
use crate::archivo::{
    Archivo, CambioEstado, Entrada, Estado, EstadoVolumen, Mapeable, Marca, Nodo, modo, numero_aparato, o,
};
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::sistema::Credenciales;
use crate::usuario::{Destino, Origen};

/// El error de Linux de cada error del servicio.
pub fn errno_de(e: &ErrorArchivos) -> Errno {
    match e {
        ErrorArchivos::NoExiste | ErrorArchivos::NodoInvalido => Errno::ENOENT,
        ErrorArchivos::YaExiste => Errno::EEXIST,
        ErrorArchivos::NoEsDirectorio => Errno::ENOTDIR,
        ErrorArchivos::EsDirectorio => Errno::EISDIR,
        ErrorArchivos::DirectorioNoVacio => Errno::ENOTEMPTY,
        ErrorArchivos::SinPermiso | ErrorArchivos::Revocada => Errno::EACCES,
        ErrorArchivos::NoPermitido => Errno::EPERM,
        ErrorArchivos::SoloLectura => Errno::EROFS,
        ErrorArchivos::SinEspacio | ErrorArchivos::SinNodos => Errno::ENOSPC,
        ErrorArchivos::CuotaExcedida { .. } => Errno::EDQUOT,
        ErrorArchivos::NombreLargo | ErrorArchivos::EnlaceLargo => Errno::ENAMETOOLONG,
        ErrorArchivos::NombreInvalido | ErrorArchivos::ArgumentoInvalido => Errno::EINVAL,
        ErrorArchivos::DemasiadosEnlaces => Errno::EMLINK,
        ErrorArchivos::ArchivoGrande => Errno::EFBIG,
        ErrorArchivos::Ocupado => Errno::EBUSY,
        ErrorArchivos::CruceDeVolumenes => Errno::EXDEV,
        ErrorArchivos::NoSoportado => Errno::EOPNOTSUPP,
        ErrorArchivos::DemasiadosSimbolicos => Errno::ELOOP,
        ErrorArchivos::SinMemoria => Errno::ENOMEM,
        ErrorArchivos::Corrupto { .. } | ErrorArchivos::Bloques(_) => Errno::EIO,
    }
}

/// El error de Linux de cada fallo de una petición.
pub fn errno(e: ErrorServicio) -> Errno {
    match e {
        ErrorServicio::Archivos { error, texto } => {
            // Un volumen dañado o un disco que falla se ven enteros (D-035).
            if matches!(error, ErrorArchivos::Corrupto { .. } | ErrorArchivos::Bloques(_)) {
                nv::eprintln!("linux: {}", texto);
            }
            errno_de(&error)
        }
        ErrorServicio::Sistema(nv::Error::SinRecursos) => Errno::ENFILE,
        ErrorServicio::Sistema(nv::Error::NoSoportado) => Errno::EOPNOTSUPP,
        ErrorServicio::Sistema(e) => Errno::from(e),
    }
}

/// Un archivo abierto en el servicio; se cierra al soltar el último.
pub struct Manija {
    pub cliente: Arc<Cliente>,
    pub id: u32,
    /// Lo mismo en las conexiones de otras identidades que lo usaron, con su
    /// número allí (0 = no se le puede dar). No sostiene esas conexiones: al
    /// cerrarse una, lo suyo ya se cerró.
    compartida: Mutex<Vec<(Weak<Cliente>, u32)>>,
}

impl Manija {
    pub fn nueva(cliente: Arc<Cliente>, id: u32) -> Arc<Manija> {
        Arc::new(Manija { cliente, id, compartida: Mutex::new(Vec::new()) })
    }

    /// Su número en la conexión de `c`. Si lo abrió otra identidad, su conexión se
    /// lo cede a la de `c` la primera vez.
    pub fn numero_en(&self, c: &Credenciales) -> Option<u32> {
        if Arc::ptr_eq(&self.cliente, &c.archivos) {
            return Some(self.id);
        }
        let anotado = |v: &[(Weak<Cliente>, u32)]| {
            v.iter().find(|(x, _)| x.as_ptr() == Arc::as_ptr(&c.archivos)).map(|(_, id)| *id)
        };
        let hay = anotado(&self.compartida.tomar());
        let id = match hay {
            Some(id) => id,
            None => {
                let nuevo = match self.cliente.ceder(self.id).and_then(|m| c.archivos.recibir(&m)) {
                    Ok(id) => id,
                    // Ni en su espacio de nombres se ve, ni la revocada vuelve.
                    Err(e) if e.es(ErrorArchivos::NoExiste) || e.es(ErrorArchivos::Revocada) => 0,
                    Err(_) => return None,
                };
                let mut v = self.compartida.tomar();
                match anotado(&v) {
                    // Otro hilo lo pidió a la vez: sobra el de este.
                    Some(otro) => {
                        drop(v);
                        if nuevo != 0 {
                            let _ = c.archivos.cerrar(nuevo);
                        }
                        otro
                    }
                    None => {
                        v.retain(|(x, _)| x.strong_count() != 0);
                        v.push((Arc::downgrade(&c.archivos), nuevo));
                        nuevo
                    }
                }
            }
        };
        (id != 0).then_some(id)
    }

    fn archivo(&self) -> ManuallyDrop<archivos::cliente::Archivo<'_>> {
        self.cliente.prestar(self.id)
    }
}

impl Drop for Manija {
    fn drop(&mut self) {
        // Si la conexión se revocó, el servicio ya lo cerró.
        let _ = self.cliente.cerrar(self.id);
        for (cliente, id) in self.compartida.tomar().drain(..) {
            if id != 0
                && let Some(cliente) = cliente.upgrade()
            {
                let _ = cliente.cerrar(id);
            }
        }
    }
}

fn marca(t: Tiempo) -> Marca {
    Marca { segundos: t.segundos, nanosegundos: i64::from(t.nanosegundos) }
}

fn tiempo(m: Option<Marca>) -> Tiempo {
    match m {
        Some(m) => Tiempo::nuevo(m.segundos, m.nanosegundos.clamp(0, 999_999_999) as u32),
        None => ahora(),
    }
}

/// La hora de ahora.
pub fn ahora() -> Tiempo {
    let ns = nv::tiempo::pared();
    Tiempo::nuevo(ns.div_euclid(1_000_000_000), ns.rem_euclid(1_000_000_000) as u32)
}

fn bits_de_tipo(t: TipoNodo) -> u32 {
    match t {
        TipoNodo::Archivo => modo::REGULAR,
        TipoNodo::Directorio => modo::DIRECTORIO,
        TipoNodo::EnlaceSimbolico => modo::ENLACE,
        TipoNodo::AparatoBloques => modo::BLOQUES,
        TipoNodo::AparatoCaracteres => modo::CARACTERES,
        TipoNodo::Tuberia => modo::TUBERIA,
        TipoNodo::Enchufe => modo::SOCKET,
    }
}

/// `st_dev` de un volumen del servicio: como un disco, con su número.
pub fn aparato_de(volumen: u64) -> u64 {
    numero_aparato(8, volumen as u32)
}

pub fn estado_desde(a: &Atributos, volumen: u64) -> Estado {
    Estado {
        aparato: aparato_de(volumen),
        nodo: a.nodo,
        modo: bits_de_tipo(a.tipo) | u32::from(a.permisos.bits()),
        enlaces: a.enlaces,
        dueno: a.dueno,
        grupo: a.grupo,
        aparato_propio: a.aparato.map(|d| numero_aparato(d.mayor, d.menor)).unwrap_or(0),
        tamano: a.tamano,
        tamano_bloque: 4096,
        bloques: a.bloques,
        acceso: marca(a.acceso),
        modificacion: marca(a.modificacion),
        cambio: marca(a.cambio),
        creacion: marca(a.creacion),
    }
}

/// `dir` + `/` + `nombre`.
pub fn unir(dir: &[u8], nombre: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(dir.len() + 1 + nombre.len());
    v.extend_from_slice(dir);
    if v.last() != Some(&b'/') && !nombre.is_empty() {
        v.push(b'/');
    }
    v.extend_from_slice(nombre);
    v
}

/// Lo que hay en una ruta ya comprobada: si ahora es otra cosa (un enlace en
/// medio, o falta), no existe.
fn mirar(cliente: &Cliente, base: u32, ruta: &[u8]) -> Res<Resuelto> {
    let r = cliente.resolver(base, ruta, 0, 0).map_err(errno)?;
    let componentes = ruta.split(|b| *b == b'/').filter(|c| !c.is_empty()).count() as u64;
    if r.codigo == resolver::FALTA || r.codigo == resolver::ENLACE && r.recorridos < componentes {
        return Err(Errno::ENOENT);
    }
    Ok(r)
}

// ---- Nodos ---------------------------------------------------------------

/// Un nodo del disco.
pub struct Real {
    ruta: Vec<u8>,
    manija: Option<Arc<Manija>>,
    /// Lo que hay que bajar desde `manija` hasta él, sin enlaces ni `..`;
    /// vacío si `manija` es él mismo.
    bajo: Vec<u8>,
    /// Los atributos que dio la resolución que lo encontró, para que el primer
    /// `estado` no vuelva a preguntar. Se gastan al usarse.
    reciente: Mutex<Option<Estado>>,
    /// Lo mismo con el destino, si es un enlace (`readlink`).
    destino: Mutex<Option<Vec<u8>>>,
}

impl Real {
    pub fn nuevo(ruta: Vec<u8>) -> Arc<Real> {
        Real::con(ruta, None)
    }

    /// El que está abierto en `manija`.
    pub fn con(ruta: Vec<u8>, manija: Option<Arc<Manija>>) -> Arc<Real> {
        Arc::new(Real { ruta, manija, bajo: Vec::new(), reciente: Mutex::new(None), destino: Mutex::new(None) })
    }

    /// El de `nombre` (uno o varios componentes ya comprobados, sin `..`; vacío
    /// = él mismo) dentro de este: parte de la misma apertura. `estado` y, si es
    /// un enlace, `destino` son los que leyó la resolución.
    pub fn bajar(&self, nombre: &[u8], estado: Option<Estado>, destino: Option<Vec<u8>>) -> Arc<Real> {
        Arc::new(Real {
            ruta: unir(&self.ruta, nombre),
            manija: self.manija.clone(),
            bajo: if self.manija.is_some() { self.desde_manija(nombre) } else { Vec::new() },
            reciente: Mutex::new(estado),
            destino: Mutex::new(destino),
        })
    }

    /// El directorio que lo contiene, si está por debajo de la apertura de la
    /// que parte.
    pub fn subir(&self) -> Option<Arc<Real>> {
        if self.bajo.is_empty() {
            return None;
        }
        let corte = self.bajo.iter().rposition(|b| *b == b'/').unwrap_or(0);
        Some(Arc::new(Real {
            ruta: super::rutas::padre(&self.ruta).to_vec(),
            manija: self.manija.clone(),
            bajo: self.bajo[..corte].to_vec(),
            reciente: Mutex::new(None),
            destino: Mutex::new(None),
        }))
    }

    /// El mismo tras cambiar de nombre esos directorios; `None` si no le toca.
    pub fn renombrado(&self, pares: &[Par]) -> Option<Arc<Real>> {
        let ruta = trasladar(&self.ruta, pares)?;
        let (mut manija, mut bajo) = (self.manija.clone(), Vec::new());
        if !self.bajo.is_empty() {
            let apertura = &self.ruta[..self.ruta.len().saturating_sub(self.bajo.len())];
            let apertura = apertura.strip_suffix(b"/").unwrap_or(apertura);
            let ahora = trasladar(apertura, pares);
            match debajo_de(&ruta, ahora.as_deref().unwrap_or(apertura)) {
                Some(resto) => bajo = resto.to_vec(),
                // Salió de debajo de la apertura.
                None => manija = None,
            }
        }
        Some(Arc::new(Real { ruta, manija, bajo, reciente: Mutex::new(None), destino: Mutex::new(None) }))
    }

    /// `nombre` dentro de él, visto desde `manija`. Nunca empieza con `/`: para
    /// el servicio eso sería desde la raíz.
    fn desde_manija(&self, nombre: &[u8]) -> Vec<u8> {
        if self.bajo.is_empty() { nombre.to_vec() } else { unir(&self.bajo, nombre) }
    }

    /// Su ruta en Nuvarok.
    pub fn ruta(&self) -> &[u8] {
        &self.ruta
    }

    /// Su propia apertura, si está abierto él y no un directorio de arriba.
    pub fn abierto(&self) -> Option<&Arc<Manija>> {
        self.manija.as_ref().filter(|_| self.bajo.is_empty())
    }

    /// Cómo pedirlo por la conexión de `c`: desde el archivo abierto, o por su
    /// ruta si no lo hay o no se le puede dar a ella.
    pub fn base(&self, c: &Credenciales) -> (u32, &[u8]) {
        match self.manija.as_ref().and_then(|m| m.numero_en(c)) {
            Some(id) => (id, &self.bajo),
            None => (0, &self.ruta),
        }
    }

    /// Cómo pedir `nombre` dentro de él.
    pub fn dentro(&self, c: &Credenciales, nombre: &[u8]) -> (u32, Vec<u8>) {
        match self.manija.as_ref().and_then(|m| m.numero_en(c)) {
            Some(id) => (id, self.desde_manija(nombre)),
            None => (0, unir(&self.ruta, nombre)),
        }
    }

    /// Los atributos tal como están, sin gastar ni usar los recientes.
    fn mirar(&self, h: &Hilo) -> Res<Resuelto> {
        let c = h.credenciales();
        let (base, ruta) = self.base(&c);
        mirar(&c.archivos, base, ruta)
    }

    fn convertir(c: &CambioEstado) -> (Cambios, bool) {
        let tiempos = [c.acceso, c.modificacion];
        let solo_ahora = tiempos.iter().all(|t| !matches!(t, Some(Some(_))));
        let cambios = Cambios {
            permisos: c.permisos.map(|p| Permisos::desde_bits((p & 0o7777) as u16)),
            dueno: c.dueno,
            grupo: c.grupo,
            tamano: c.tamano,
            acceso: c.acceso.map(tiempo),
            modificacion: c.modificacion.map(tiempo),
            cambio: None,
            creacion: None,
        };
        (cambios, solo_ahora && tiempos.iter().any(Option::is_some))
    }
}

impl Nodo for Real {
    fn estado(&self, h: &Hilo) -> Res<Estado> {
        if let Some(e) = self.reciente.tomar().take() {
            return Ok(e);
        }
        let r = self.mirar(h)?;
        Ok(estado_desde(&r.atributos, r.volumen))
    }

    fn abrir(self: Arc<Self>, h: &Hilo, banderas: u32) -> Res<Arc<dyn Archivo>> {
        let c = h.credenciales();
        let (base, ruta) = self.base(&c);
        let r = c.archivos.resolver(base, ruta, resolver::ABRIR | opciones_de(banderas), 0).map_err(errno)?;
        if r.codigo != resolver::LLEGO {
            return Err(if r.codigo == resolver::ENLACE { Errno::ELOOP } else { Errno::ENOENT });
        }
        abrir_resuelto(h, &c.archivos, &r, &self, banderas).map(|(a, _)| a)
    }

    fn cambiar(&self, h: &Hilo, cambios: &CambioEstado) -> Res<()> {
        let (cambios, tiempos_ahora) = Real::convertir(cambios);
        if cambios.es_vacio() {
            return Ok(());
        }
        let c = h.credenciales();
        let (base, ruta) = self.base(&c);
        if ruta.is_empty() && base != 0 {
            c.archivos.prestar(base).cambiar(&cambios, tiempos_ahora).map_err(errno)?;
        } else {
            let mut opciones = cambiar::NO_SEGUIR;
            if tiempos_ahora {
                opciones |= cambiar::TIEMPOS_AHORA;
            }
            c.archivos.cambiar_ruta_en(base, ruta, &cambios, opciones).map_err(errno)?;
        }
        Ok(())
    }

    fn buscar(&self, h: &Hilo, nombre: &[u8]) -> Res<Arc<dyn Nodo>> {
        let c = h.credenciales();
        let (base, ruta) = self.dentro(&c, nombre);
        let r = mirar(&c.archivos, base, &ruta)?;
        let estado = estado_desde(&r.atributos, r.volumen);
        Ok(self.bajar(nombre, Some(estado), None))
    }

    fn crear(&self, h: &Hilo, nombre: &[u8], modo_pedido: u32, aparato: u64) -> Res<Arc<dyn Nodo>> {
        let c = h.credenciales();
        let (base, ruta) = self.dentro(&c, nombre);
        let permisos = modo_pedido & 0o7777;
        let tipo = match modo_pedido & modo::TIPO {
            0 | modo::REGULAR => TipoNodo::Archivo,
            modo::DIRECTORIO => TipoNodo::Directorio,
            modo::TUBERIA => TipoNodo::Tuberia,
            modo::SOCKET => TipoNodo::Enchufe,
            modo::CARACTERES => TipoNodo::AparatoCaracteres,
            modo::BLOQUES => TipoNodo::AparatoBloques,
            _ => return Err(Errno::EINVAL),
        };
        match tipo {
            TipoNodo::Archivo => {
                let opciones = resolver::ABRIR | abrir::CREAR | abrir::EXCLUSIVO;
                let r = c.archivos.resolver(base, &ruta, opciones, permisos).map_err(errno)?;
                if r.codigo != resolver::CREADO {
                    return Err(Errno::EEXIST);
                }
                let _ = c.archivos.cerrar(r.manija);
            }
            TipoNodo::Directorio => c.archivos.crear_directorio_en(base, &ruta, permisos).map_err(errno)?,
            _ => {
                let mayor = ((aparato >> 8) & 0xfff | (aparato >> 32) & !0xfff) as u32;
                let menor = (aparato & 0xff | (aparato >> 12) & !0xff) as u32;
                c.archivos.crear_nodo(base, &ruta, tipo, permisos, (mayor, menor)).map_err(sin_soporte_es_eperm)?;
            }
        }
        Ok(self.bajar(nombre, None, None))
    }

    fn crear_enlace(&self, h: &Hilo, nombre: &[u8], destino: &[u8]) -> Res<()> {
        let c = h.credenciales();
        let (base, ruta) = self.dentro(&c, nombre);
        c.archivos.crear_simbolico_en(base, &ruta, destino).map_err(sin_soporte_es_eperm)
    }

    fn enlazar(&self, h: &Hilo, nombre: &[u8], existente: &Arc<dyn Nodo>) -> Res<()> {
        let existente = existente.como_cualquiera().downcast_ref::<Real>().ok_or(Errno::EXDEV)?;
        let c = h.credenciales();
        let (base, ruta) = self.dentro(&c, nombre);
        let (base_e, ruta_e) = existente.base(&c);
        let opciones = if ruta_e.is_empty() && base_e != 0 { enlazar::ABIERTO } else { 0 };
        c.archivos.enlazar_en(base_e, ruta_e, base, &ruta, opciones).map_err(sin_soporte_es_eperm)
    }

    fn quitar(&self, h: &Hilo, nombre: &[u8], directorio: bool) -> Res<()> {
        let c = h.credenciales();
        let (base, ruta) = self.dentro(&c, nombre);
        c.archivos.borrar_en(base, &ruta, directorio).map_err(errno)?;
        // Lo que quedaba mapeado sin usarse ya no retiene el espacio.
        soltar_mapeos_sin_uso();
        Ok(())
    }

    fn renombrar(&self, h: &Hilo, nombre: &[u8], a: &Arc<dyn Nodo>, nuevo: &[u8], banderas: u32) -> Res<()> {
        const SIN_REEMPLAZAR: u32 = 1;
        const INTERCAMBIAR: u32 = 2;
        let a = a.como_cualquiera().downcast_ref::<Real>().ok_or(Errno::EXDEV)?;
        let opciones = match banderas {
            0 => 0,
            SIN_REEMPLAZAR => renombrar::SIN_REEMPLAZAR,
            INTERCAMBIAR => renombrar::INTERCAMBIAR,
            _ => return Err(Errno::EINVAL),
        };
        let c = h.credenciales();
        let (base, ruta) = self.dentro(&c, nombre);
        let (base_a, ruta_a) = a.dentro(&c, nuevo);
        c.archivos.renombrar_en(base, &ruta, base_a, &ruta_a, opciones).map_err(errno)?;
        soltar_mapeos_sin_uso();
        Ok(())
    }

    fn leer_enlace(&self, h: &Hilo) -> Res<Vec<u8>> {
        if let Some(d) = self.destino.tomar().take() {
            return Ok(d);
        }
        // Si la resolución que lo acaba de encontrar ya dijo que es otra cosa,
        // no hay que preguntar de nuevo (`realpath` prueba así cada parte).
        if self.reciente.tomar().take().is_some_and(|e| !e.es(modo::ENLACE)) {
            return Err(Errno::EINVAL);
        }
        let r = self.mirar(h)?;
        if r.codigo != resolver::ENLACE {
            return Err(Errno::EINVAL);
        }
        Ok(r.destino)
    }

    fn volumen(&self, h: &Hilo) -> Res<EstadoVolumen> {
        let c = h.credenciales();
        let (base, ruta) = self.base(&c);
        let i = c.archivos.info_volumen_en(base, ruta).map_err(errno)?;
        let tipo = match i.formato.as_str() {
            "ext2" | "ext3" | "ext4" => 0xEF53,
            "btrfs" => 0x9123_683E,
            "ntfs" => 0x5346_544E,
            f if f.starts_with("fat") || f.starts_with("vfat") || f.starts_with("FAT") => 0x4D44,
            // Lo que vive en memoria.
            _ => 0x0102_1994,
        };
        Ok(EstadoVolumen {
            tipo,
            tamano_bloque: u64::from(i.tamano_bloque),
            bloques: i.bloques_totales,
            libres: i.bloques_libres,
            disponibles: i.bloques_disponibles,
            nodos: i.nodos_totales,
            nodos_libres: i.nodos_libres,
            nombre_maximo: u64::from(i.nombre_maximo),
            banderas: u64::from(i.solo_lectura),
        })
    }

    fn atributo_extendido(&self, h: &Hilo, nombre: &[u8]) -> Res<Vec<u8>> {
        let c = h.credenciales();
        let (base, ruta) = self.base(&c);
        c.archivos.leer_extendido(base, ruta, nombre, abrir::NO_SEGUIR).map_err(errno)?.ok_or(Errno::ENODATA)
    }

    fn fijar_atributo_extendido(&self, h: &Hilo, nombre: &[u8], valor: Option<&[u8]>, banderas: u32) -> Res<()> {
        const CREAR: u32 = 1;
        const REEMPLAZAR: u32 = 2;
        let mut opciones = abrir::NO_SEGUIR;
        if banderas & CREAR != 0 {
            opciones |= extendido::CREAR;
        }
        if banderas & REEMPLAZAR != 0 {
            opciones |= extendido::REEMPLAZAR;
        }
        let c = h.credenciales();
        let (base, ruta) = self.base(&c);
        let estaba = c.archivos.fijar_extendido(base, ruta, nombre, valor, opciones).map_err(errno)?;
        if !estaba && (valor.is_none() || banderas & REEMPLAZAR != 0) {
            return Err(Errno::ENODATA);
        }
        Ok(())
    }

    fn atributos_extendidos(&self, h: &Hilo) -> Res<Vec<Vec<u8>>> {
        let c = h.credenciales();
        let (base, ruta) = self.base(&c);
        match c.archivos.listar_extendidos(base, ruta, abrir::NO_SEGUIR).map_err(errno) {
            // Un formato que no los guarda no tiene ninguno.
            Err(Errno::EOPNOTSUPP) => Ok(Vec::new()),
            r => r,
        }
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

/// Lo que un formato no sabe hacer (enlaces en FAT) es `EPERM` en Linux.
fn sin_soporte_es_eperm(e: ErrorServicio) -> Errno {
    match errno(e) {
        Errno::EOPNOTSUPP => Errno::EPERM,
        e => e,
    }
}

// ---- Abrir ---------------------------------------------------------------

/// Las `abrir::*` del servicio para unas banderas `o::*` (sin crear). Agregar
/// no se le pide: `F_SETFL` puede cambiarlo, así que se escribe al final cada
/// vez.
pub fn opciones_de(banderas: u32) -> u32 {
    if banderas & o::RUTA != 0 {
        return if banderas & o::DIRECTORIO != 0 { abrir::DIRECTORIO } else { 0 };
    }
    let mut v = match banderas & o::MODO {
        o::SOLO_LEER => abrir::LEER,
        o::SOLO_ESCRIBIR => abrir::ESCRIBIR,
        _ => abrir::LEER | abrir::ESCRIBIR,
    };
    if banderas & o::TRUNCAR != 0 {
        v |= abrir::TRUNCAR;
    }
    if banderas & o::DIRECTORIO != 0 {
        v |= abrir::DIRECTORIO;
    }
    v
}

/// Lo abierto de lo que dijo `resolver` (con `ABRIR`, o el nodo especial que
/// encontró), y su nodo. `encontrado` es el nodo por el que se preguntó.
pub fn abrir_resuelto(
    h: &Hilo,
    cliente: &Arc<Cliente>,
    r: &Resuelto,
    encontrado: &Real,
    banderas: u32,
) -> Res<(Arc<dyn Archivo>, Arc<Real>)> {
    let estado = estado_desde(&r.atributos, r.volumen);
    if r.manija != 0 {
        let manija = Manija::nueva(cliente.clone(), r.manija);
        let abierto = RealAbierto {
            manija: manija.clone(),
            aparato: estado.aparato,
            nodo: estado.nodo,
            directorio: estado.es(modo::DIRECTORIO),
            solo_ruta: banderas & o::RUTA != 0,
            banderas: AtomicU32::new(banderas),
            lista: Mutex::new(None),
            ruta: encontrado.ruta.clone(),
            volumen: r.volumen,
            visto: Mutex::new(r.version.map(|v| (v, estado))),
            siguiente: AtomicU64::new(0),
            sin_guardar: AtomicBool::new(false),
        };
        return Ok((Arc::new(abierto), Real::con(encontrado.ruta.clone(), Some(manija))));
    }
    let nodo = encontrado.bajar(b"", None, None);
    let archivo = abrir_especial(h, &estado, banderas, nodo.clone())?;
    Ok((archivo, nodo))
}

/// Si la identidad de `h` puede abrir así un nodo especial (el servicio solo
/// comprueba lo que abre él).
pub fn puede_abrir(h: &Hilo, e: &Estado, banderas: u32) -> bool {
    const SALTARSE_PERMISOS: u32 = 1;
    let c = h.credenciales();
    if c.puede(SALTARSE_PERMISOS) {
        return true;
    }
    let pide = match banderas & o::MODO {
        o::SOLO_LEER => 4,
        o::SOLO_ESCRIBIR => 2,
        _ => 6,
    };
    let bits = if c.fsuid == e.dueno {
        e.modo >> 6
    } else if c.es_del_grupo(e.grupo) {
        e.modo >> 3
    } else {
        e.modo
    };
    bits & pide == pide
}

/// Lo que no es archivo ni directorio: tuberías y aparatos con nombre; con
/// `O_PATH`, cualquier cosa.
pub fn abrir_especial(h: &Hilo, estado: &Estado, banderas: u32, nodo: Arc<dyn Nodo>) -> Res<Arc<dyn Archivo>> {
    if banderas & o::RUTA != 0 {
        return Ok(Arc::new(SoloRuta { nodo }));
    }
    if banderas & o::DIRECTORIO != 0 {
        return Err(Errno::ENOTDIR);
    }
    if !puede_abrir(h, estado, banderas) {
        return Err(Errno::EACCES);
    }
    match estado.modo & modo::TIPO {
        modo::TUBERIA => crate::eventos::abrir_fifo(h, estado.aparato, estado.nodo, banderas),
        tipo @ (modo::CARACTERES | modo::BLOQUES) => {
            let aparato = crate::archivos::virtuales::APARATOS
                .tomar()
                .iter()
                .find(|a| a.modo & modo::TIPO == tipo && numero_aparato(a.mayor, a.menor) == estado.aparato_propio)
                .cloned()
                .ok_or(Errno::ENXIO)?;
            (aparato.abrir)(h, banderas)
        }
        modo::ENLACE => Err(Errno::ELOOP),
        // Un enchufe no se abre: se conecta.
        _ => Err(Errno::ENXIO),
    }
}

/// Algo abierto con `O_PATH` que el servicio no tiene abierto.
pub struct SoloRuta {
    pub nodo: Arc<dyn Nodo>,
}

impl Archivo for SoloRuta {
    fn estado(&self, h: &Hilo) -> Res<Estado> {
        self.nodo.estado(h)
    }

    fn nombre(&self) -> String {
        String::new()
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

// ---- Lo abierto ----------------------------------------------------------

/// Bytes de cada memoria de traslado.
const TRASLADO: usize = 1 << 20;

/// Las que se guardan para la siguiente transferencia.
const TRASLADOS_GUARDADOS: usize = 4;

/// Memoria compartida con el servicio para mover mucho de una vez.
struct Traslado {
    memoria: Memoria,
    direccion: usize,
}

static TRASLADOS: Mutex<Vec<Traslado>> = Mutex::new(Vec::new());

impl Traslado {
    fn tomar() -> Res<Traslado> {
        if let Some(t) = TRASLADOS.tomar().pop() {
            return Ok(t);
        }
        let memoria = Memoria::crear(TRASLADO as u64)?;
        let direccion = nv::memoria::mapear(&memoria, 0, TRASLADO, mapeo::LEER | mapeo::ESCRIBIR)?;
        Ok(Traslado { memoria, direccion })
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SEGURIDAD: el mapeo es de `TRASLADO` bytes y solo lo tiene quien
        // tiene este `Traslado`; el servicio escribe en él mientras esperamos
        // su respuesta, sin ninguna referencia viva.
        unsafe { core::slice::from_raw_parts_mut(self.direccion as *mut u8, TRASLADO) }
    }

    fn devolver(self) {
        let mut libres = TRASLADOS.tomar();
        if libres.len() < TRASLADOS_GUARDADOS {
            libres.push(self);
            return;
        }
        drop(libres);
        // SEGURIDAD: nadie más tiene la dirección.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, TRASLADO) };
    }
}

/// Un archivo o directorio del disco abierto; con `O_PATH`, cualquier nodo suyo.
pub struct RealAbierto {
    manija: Arc<Manija>,
    aparato: u64,
    nodo: u64,
    directorio: bool,
    solo_ruta: bool,
    banderas: AtomicU32,
    /// Las entradas tal como estaban al empezar a leer el directorio: las
    /// posiciones de `getdents` son índices en ellas y no se mueven.
    lista: Mutex<Option<Arc<Vec<Entrada>>>>,
    ruta: Vec<u8>,
    volumen: u64,
    /// Sus atributos y la versión en que valen.
    visto: Mutex<Option<(Version, Estado)>>,
    /// Dónde terminó la última lectura chica: la que sigue ahí va en secuencia.
    siguiente: AtomicU64,
    /// Lo suyo no se puede guardar.
    sin_guardar: AtomicBool,
}

/// Lo leído de a poco se trae y se guarda por bloques de esto.
const BLOQUE: usize = MAX_DATOS;
/// Lo que se pide de una vez para que cuente como poco.
const POCO: usize = BLOQUE / 4;
/// Lo guardado es de todos los programas de la distribución; se reparte en grupos, cada uno
/// con su candado, para que no se esperen: 256 bloques, 8 MiB como mucho.
const GRUPOS: usize = 64;
const POR_GRUPO: usize = 4;

struct Bloque {
    aparato: u64,
    nodo: u64,
    numero: u64,
    version: Version,
    /// Menos que `BLOQUE` solo si ahí termina el archivo.
    datos: Arc<Vec<u8>>,
}

/// Los bloques guardados; en cada grupo, del que hace más que no se usa al último.
static GUARDADOS: [Mutex<Vec<Bloque>>; GRUPOS] = [const { Mutex::new(Vec::new()) }; GRUPOS];

fn grupo_de(aparato: u64, nodo: u64, numero: u64) -> &'static Mutex<Vec<Bloque>> {
    let mezcla = (nodo.rotate_left(20) ^ aparato.rotate_left(50) ^ numero).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    &GUARDADOS[(mezcla >> 32) as usize % GRUPOS]
}

/// El bloque de ese archivo, si está y sigue valiendo.
fn guardado(aparato: u64, nodo: u64, numero: u64, ahora: Version) -> Option<Arc<Vec<u8>>> {
    let mut v = grupo_de(aparato, nodo, numero).tomar();
    let k = v.iter().position(|b| (b.nodo, b.numero, b.aparato) == (nodo, numero, aparato))?;
    let b = v.remove(k);
    if b.version != ahora {
        // Su memoria se suelta sin el candado.
        drop(v);
        return None;
    }
    let datos = b.datos.clone();
    v.push(b);
    Some(datos)
}

fn guardar(b: Bloque) {
    let mut v = grupo_de(b.aparato, b.nodo, b.numero).tomar();
    let mismo = v.iter().position(|x| (x.nodo, x.numero, x.aparato) == (b.nodo, b.numero, b.aparato));
    let sale = mismo.or((v.len() >= POR_GRUPO).then_some(0)).map(|k| v.remove(k));
    v.push(b);
    drop(v);
    drop(sale);
}

impl RealAbierto {
    pub fn manija(&self) -> &Arc<Manija> {
        &self.manija
    }

    pub fn es_directorio(&self) -> bool {
        self.directorio
    }

    /// `(st_dev, st_ino)`.
    pub fn identidad(&self) -> (u64, u64) {
        (self.aparato, self.nodo)
    }

    /// Una lectura chica, con lo ya leído por cualquier apertura del mismo archivo. Los
    /// bloques se traen cuando se lee en secuencia. `None` si hay que pedirla como siempre.
    fn leer_poco(&self, posicion: u64, d: &mut Destino<'_>) -> Option<Res<usize>> {
        let total = d.restante();
        if total == 0 || total > POCO || self.sin_guardar.load(Ordering::Relaxed) {
            return None;
        }
        let fin = posicion.checked_add(total as u64)?;
        let en_secuencia = posicion != 0 && self.siguiente.swap(fin, Ordering::Relaxed) == posicion;
        let versiones = self.manija.cliente.versiones()?;
        let mut hecho = 0usize;
        while hecho < total {
            let p = posicion + hecho as u64;
            let (numero, desde) = (p / BLOQUE as u64, (p % BLOQUE as u64) as usize);
            let ahora = versiones.de_nodo(self.volumen, self.nodo);
            let datos = match guardado(self.aparato, self.nodo, numero, ahora) {
                Some(datos) => datos,
                None if !en_secuencia && hecho == 0 => return None,
                None => {
                    let (datos, version) = match self.manija.archivo().leer_con_version(numero * BLOQUE as u64, BLOQUE) {
                        Ok(r) => r,
                        // El fallo, si sigue, lo da la lectura de siempre.
                        Err(_) if hecho == 0 => return None,
                        Err(_) => break,
                    };
                    let datos = Arc::new(datos);
                    match version {
                        Some(version) => {
                            guardar(Bloque { aparato: self.aparato, nodo: self.nodo, numero, version, datos: datos.clone() });
                        }
                        None => self.sin_guardar.store(true, Ordering::Relaxed),
                    }
                    datos
                }
            };
            let parte = &datos[desde.min(datos.len())..];
            let parte = &parte[..parte.len().min(total - hecho)];
            if parte.is_empty() {
                break;
            }
            match d.poner(parte) {
                Ok(n) => {
                    hecho += n;
                    if n < parte.len() {
                        break;
                    }
                }
                Err(e) if hecho == 0 => return Some(Err(e)),
                Err(_) => break,
            }
        }
        // Donde terminó de verdad: al final del archivo es menos de lo que se pidió.
        self.siguiente.store(posicion + hecho as u64, Ordering::Relaxed);
        Some(Ok(hecho))
    }

    fn sincrono(&self) -> Res<()> {
        if self.banderas.load(Ordering::Relaxed) & (o::DSYNC | o::SYNC) != 0 {
            self.manija.archivo().vaciar().map_err(errno)?;
        }
        Ok(())
    }

    /// Escribe `o` en `posicion`, o al final si es `None`. Devuelve cuánto y
    /// dónde quedó el final de lo escrito.
    fn mandar(&self, posicion: Option<u64>, o: &mut Origen<'_>) -> Res<(usize, u64)> {
        let total = o.restante();
        let archivo = self.manija.archivo();
        let mut hecho = 0usize;
        let mut fin = posicion.unwrap_or(0);
        let mut traslado = if total > MAX_DATOS { Some(Traslado::tomar()?) } else { None };
        let mut chico = if traslado.is_none() { vec![0u8; total] } else { Vec::new() };
        let resultado = loop {
            let destino: &mut [u8] = match &mut traslado {
                Some(t) => t.bytes(),
                None => &mut chico,
            };
            let pedir = (total - hecho).min(destino.len());
            let sacados = match o.sacar(&mut destino[..pedir]) {
                Ok(n) => n.min(pedir),
                Err(e) => break Err(e),
            };
            if sacados == 0 {
                break Ok(());
            }
            let lugar = posicion.map(|p| p + hecho as u64);
            let escrito = match (&traslado, lugar) {
                (Some(t), Some(p)) => archivo
                    .escribir_desde_memoria(p, &t.memoria, 0, sacados as u64)
                    .map(|n| (n as usize, p + n)),
                (Some(t), None) => {
                    archivo.agregar_desde_memoria(&t.memoria, 0, sacados as u64).map(|(n, f)| (n as usize, f))
                }
                (None, Some(p)) => archivo.escribir_en(p, &chico[..sacados]).map(|n| (n, p + n as u64)),
                (None, None) => archivo.agregar(&chico[..sacados]),
            };
            match escrito {
                Ok((n, f)) => {
                    hecho += n;
                    fin = f;
                    if n < sacados || hecho >= total {
                        break Ok(());
                    }
                }
                Err(e) => break Err(errno(e)),
            }
        };
        if let Some(t) = traslado {
            t.devolver();
        }
        match resultado {
            Err(e) if hecho == 0 => Err(e),
            _ => {
                self.sincrono()?;
                Ok((hecho, fin))
            }
        }
    }

    /// Pone ceros en `[desde, hasta)`.
    fn poner_ceros(&self, desde: u64, hasta: u64) -> Res<()> {
        let ceros = vec![0u8; MAX_DATOS];
        let archivo = self.manija.archivo();
        let mut p = desde;
        while p < hasta {
            let n = (hasta - p).min(MAX_DATOS as u64) as usize;
            let hecho = archivo.escribir_en(p, &ceros[..n]).map_err(errno)?;
            if hecho == 0 {
                return Err(Errno::ENOSPC);
            }
            p += hecho as u64;
        }
        Ok(())
    }

    fn leer_lista(&self) -> Res<Vec<Entrada>> {
        let entradas = self.manija.archivo().entradas().map_err(errno)?;
        Ok(entradas.into_iter().map(|e| Entrada { nodo: e.nodo, tipo: e.tipo, nombre: e.nombre }).collect())
    }
}

impl Archivo for RealAbierto {
    fn leer(&self, _h: &Hilo, posicion: u64, d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        if self.directorio {
            return Err(Errno::EISDIR);
        }
        if let Some(r) = self.leer_poco(posicion, d) {
            return r;
        }
        let total = d.restante();
        let archivo = self.manija.archivo();
        if total <= MAX_DATOS {
            let mut b = vec![0u8; total];
            let n = archivo.leer_en(posicion, &mut b).map_err(errno)?;
            let n = d.poner(&b[..n])?;
            self.siguiente.store(posicion + n as u64, Ordering::Relaxed);
            return Ok(n);
        }
        let mut traslado = Traslado::tomar()?;
        let mut hecho = 0usize;
        let resultado = loop {
            let pedir = (total - hecho).min(TRASLADO);
            let n = match archivo.leer_a_memoria(posicion + hecho as u64, &traslado.memoria, 0, pedir as u64) {
                Ok(n) => (n as usize).min(pedir),
                Err(e) => break Err(errno(e)),
            };
            match d.poner(&traslado.bytes()[..n]) {
                Ok(puestos) => {
                    hecho += puestos;
                    if puestos < pedir || hecho >= total {
                        break Ok(());
                    }
                }
                Err(e) => break Err(e),
            }
        };
        traslado.devolver();
        match resultado {
            Err(e) if hecho == 0 => Err(e),
            _ => Ok(hecho),
        }
    }

    fn escribir(&self, _h: &Hilo, posicion: u64, o: &mut Origen<'_>, _espera: bool) -> Res<usize> {
        self.mandar(Some(posicion), o).map(|(n, _)| n)
    }

    fn agregar(&self, _h: &Hilo, o: &mut Origen<'_>, _espera: bool) -> Res<(usize, u64)> {
        self.mandar(None, o)
    }

    fn posicionable(&self) -> bool {
        true
    }

    fn buscar_posicion(&self, _h: &Hilo, _actual: u64, desplazamiento: i64, desde: u32) -> Option<Res<u64>> {
        const DATOS: u32 = 3;
        const HUECO: u32 = 4;
        if desde != DATOS && desde != HUECO {
            return None;
        }
        Some(match u64::try_from(desplazamiento) {
            Ok(p) => match self.manija.archivo().buscar_datos(p, desde == HUECO) {
                Ok(hallado) => hallado.ok_or(Errno::ENXIO),
                Err(e) => Err(errno(e)),
            },
            Err(_) => Err(Errno::ENXIO),
        })
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        let cliente = &self.manija.cliente;
        if let Some(v) = cliente.versiones()
            && let Some((version, estado)) = &*self.visto.tomar()
            && *version == v.de_nodo(self.volumen, self.nodo)
        {
            return Ok(estado.clone());
        }
        let r = cliente.resolver(self.manija.id, b"", 0, 0).map_err(errno)?;
        let estado = estado_desde(&r.atributos, r.volumen);
        *self.visto.tomar() = r.version.map(|v| (v, estado.clone()));
        Ok(estado)
    }

    fn entradas(&self, _h: &Hilo, posicion: u64, f: &mut dyn FnMut(Entrada, u64) -> bool) -> Res<()> {
        if !self.directorio {
            return Err(Errno::ENOTDIR);
        }
        let guardada = self.lista.tomar().clone();
        let lista = match guardada {
            Some(l) if posicion != 0 => l,
            _ => {
                let l = Arc::new(self.leer_lista()?);
                *self.lista.tomar() = Some(l.clone());
                l
            }
        };
        let desde = usize::try_from(posicion).unwrap_or(usize::MAX);
        for (i, e) in lista.iter().enumerate().skip(desde) {
            if !f(e.clone(), i as u64 + 1) {
                break;
            }
        }
        Ok(())
    }

    fn mapear(&self, h: &Hilo, escribible: bool) -> Res<Mapeable> {
        if self.directorio || self.solo_ruta {
            return Err(Errno::ENODEV);
        }
        let tamano = self.estado(h)?.tamano;
        let memoria = mapear(self, escribible)?;
        Ok(Mapeable::Memoria { memoria, tamano })
    }

    fn cambiar(&self, _h: &Hilo, cambios: &CambioEstado) -> Res<()> {
        let (cambios, tiempos_ahora) = Real::convertir(cambios);
        if !cambios.es_vacio() {
            self.manija.archivo().cambiar(&cambios, tiempos_ahora).map_err(errno)?;
        }
        Ok(())
    }

    fn asegurar(&self, _h: &Hilo, _solo_datos: bool) -> Res<()> {
        self.manija.archivo().vaciar().map_err(errno)
    }

    fn reservar(&self, h: &Hilo, modo_pedido: u32, desde: u64, largo: u64) -> Res<()> {
        const CONSERVAR: u32 = 0x01;
        const PERFORAR: u32 = 0x02;
        const CEROS: u32 = 0x10;
        const QUITAR: u32 = 0x08;
        const INSERTAR: u32 = 0x20;
        let hasta = desde.checked_add(largo).ok_or(Errno::EFBIG)?;
        // Quitar o abrir un tramo no se combina con nada.
        if modo_pedido & (QUITAR | INSERTAR) != 0 {
            let cambio = match modo_pedido {
                QUITAR => CambioTramo::Quitar,
                INSERTAR => CambioTramo::Insertar,
                _ => return Err(Errno::EINVAL),
            };
            return self.manija.archivo().cambiar_tramo(cambio, desde, largo).map_err(errno);
        }
        let tamano = self.estado(h)?.tamano;
        match modo_pedido {
            0 if hasta > tamano => {
                self.manija.archivo().truncar(hasta).map_err(errno)?;
            }
            // Reservar sin cambiar el tamaño no tiene nada que hacer: los
            // formatos asignan al escribir.
            0 | CONSERVAR => {}
            m if m == PERFORAR | CONSERVAR => {
                match self.manija.archivo().cambiar_tramo(CambioTramo::Perforar, desde, largo).map_err(errno) {
                    // Donde no se sueltan bloques, el tramo queda en ceros.
                    Err(Errno::EOPNOTSUPP) => self.poner_ceros(desde, hasta.min(tamano))?,
                    r => r?,
                }
            }
            m if m & !CONSERVAR == CEROS => {
                self.poner_ceros(desde, hasta.min(tamano))?;
                if m & CONSERVAR == 0 && hasta > tamano {
                    self.manija.archivo().truncar(hasta).map_err(errno)?;
                }
            }
            _ => return Err(Errno::EOPNOTSUPP),
        }
        Ok(())
    }

    fn banderas(&self, nuevas: u32) {
        self.banderas.store(nuevas, Ordering::Relaxed);
    }

    fn control(&self, h: &Hilo, orden: u32, argumento: u64) -> Res {
        banderas::control(h, &self.manija, orden, argumento)
    }

    fn nombre(&self) -> String {
        String::from_utf8_lossy(&self.ruta).into_owned()
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

// ---- Mapeos --------------------------------------------------------------

/// Lo que se tiene mapeado de un nodo por una conexión. El servicio da un solo
/// objeto de memoria por nodo; aquí se guardan las manijas entregadas para
/// saber cuándo nadie lo usa ya.
struct Mapeado {
    memorias: Vec<Arc<Memoria>>,
    escribible: bool,
    cliente: Arc<Cliente>,
    clave: u64,
}

/// Por `(st_dev, st_ino, conexión)`.
static MAPEOS: Mutex<BTreeMap<(u64, u64, usize), Mapeado>> = Mutex::new(BTreeMap::new());

fn mapear(a: &RealAbierto, escribible: bool) -> Res<Arc<Memoria>> {
    soltar_mapeos_sin_uso();
    let cliente = &a.manija.cliente;
    let id = (a.aparato, a.nodo, Arc::as_ptr(cliente) as usize);
    if let Some(m) = MAPEOS.tomar().get(&id) {
        if m.escribible || !escribible {
            if let Some(memoria) = m.memorias.last() {
                return Ok(memoria.clone());
            }
        }
    }
    let r = a.manija.archivo().mapear(escribible).map_err(errno)?;
    let memoria = Arc::new(r.memoria);
    let mut mapeos = MAPEOS.tomar();
    let m = mapeos.entry(id).or_insert_with(|| Mapeado {
        memorias: Vec::new(),
        escribible: false,
        cliente: cliente.clone(),
        clave: r.clave,
    });
    // El servicio cuenta un uso por cada petición: se sueltan tantos como
    // manijas se guardan.
    m.clave = r.clave;
    m.escribible |= escribible;
    m.memorias.push(memoria.clone());
    Ok(memoria)
}

/// Suelta en el servicio los mapeos cuya memoria ya nadie tiene: lo escrito por
/// ellos pasa al archivo.
///
/// Quien mapea guarda el `Arc<Memoria>` mientras exista la zona (ver
/// `Mapeable::Memoria`).
pub fn soltar_mapeos_sin_uso() {
    let mut fuera = Vec::new();
    {
        let mut mapeos = MAPEOS.tomar();
        if mapeos.is_empty() {
            return;
        }
        let libres: Vec<(u64, u64, usize)> = mapeos
            .iter()
            .filter(|(_, m)| m.memorias.iter().all(|x| Arc::strong_count(x) == 1))
            .map(|(k, _)| *k)
            .collect();
        for k in libres {
            fuera.extend(mapeos.remove(&k));
        }
    }
    for m in fuera {
        for _ in &m.memorias {
            let _ = m.cliente.desmapear(m.clave);
        }
    }
}
