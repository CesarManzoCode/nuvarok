//! Del texto de una ruta al nodo que nombra.
//!
//! La ruta de un [`Lugar`] es la física, sin enlaces ni `..`, absoluta dentro
//! de la distribución; los montajes se buscan por ella. Se recorre componente
//! por componente, salvo en los sistemas del disco: ahí los componentes se
//! juntan y se le preguntan al servicio de una vez, hasta un `..`, un punto de
//! montaje o el final. Si el servicio encuentra un enlace, dice dónde: su
//! destino entra en lo que queda por recorrer (un destino absoluto es desde la
//! raíz del proceso, la de la distribución salvo `chroot`).
//!
//! Lo que se resuelve desde un directorio abierto parte siempre de esa apertura
//! (`Real::bajar`), también tras un enlace o un `..` que vuelve hacia él: su
//! nombre pudo cambiar (E-289).

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicU32, Ordering};

use archivos::Cliente;
use archivos::cliente::Resuelto;
use archivos::protocolo::{abrir as abrir_s, resolver as resolver_s};
use biblioteca::sinc::Mutex;
use comun::archivos::TipoNodo;

use super::montajes::Montaje;
use super::reales::{self, Real};
use crate::archivo::{Abierto, Archivo, Estado, Nodo, modo, o};
use crate::errno::{Errno, Res};
use crate::eventos::avisos_archivos::{avisar, en};
use crate::hilo::Hilo;

/// Directorio actual (`AT_FDCWD`).
pub const ACTUAL: i32 = -100;

/// Un nodo y dónde está.
#[derive(Clone)]
pub struct Lugar {
    pub nodo: Arc<dyn Nodo>,
    /// `None` si no está en ningún montaje (tuberías, `memfd`).
    pub montaje: Option<Arc<Montaje>>,
    /// Ruta absoluta dentro de la distribución.
    pub ruta: Vec<u8>,
}

/// Raíz, directorio actual y `umask` (compartidos con `CLONE_FS`).
///
/// Un lugar con [`Nada`] por nodo se busca por su ruta: así se arma el primer
/// contexto de un proceso.
pub struct ContextoRutas {
    pub raiz: Mutex<Lugar>,
    pub actual: Mutex<Lugar>,
    pub mascara: AtomicU32,
}

impl ContextoRutas {
    /// El de un proceso nuevo: la raíz de su distribución y `actual` como
    /// directorio.
    pub fn inicial(actual: &[u8]) -> Arc<ContextoRutas> {
        let lugar = |ruta: &[u8]| Lugar { nodo: Arc::new(Nada), montaje: None, ruta: ruta.to_vec() };
        Arc::new(ContextoRutas {
            raiz: Mutex::new(lugar(b"/")),
            actual: Mutex::new(lugar(actual)),
            mascara: AtomicU32::new(0o022),
        })
    }

    pub fn copiar(&self) -> Arc<ContextoRutas> {
        Arc::new(ContextoRutas {
            raiz: Mutex::new(self.raiz.tomar().clone()),
            actual: Mutex::new(self.actual.tomar().clone()),
            mascara: AtomicU32::new(self.mascara.load(Ordering::Relaxed)),
        })
    }
}

/// Cómo resolver.
#[derive(Clone, Copy, Debug, Default)]
pub struct Opciones {
    /// El último componente, si es un enlace, no se sigue.
    pub sin_seguir_ultimo: bool,
    /// Ruta vacía = el propio `dirfd` (`AT_EMPTY_PATH`).
    pub vacia: bool,
    /// `RESOLVE_*` de `openat2`.
    pub resolver: u64,
}

/// `RESOLVE_*`.
pub mod restringir {
    pub const SIN_CRUZAR: u64 = 0x01;
    pub const SIN_ENLACES_MAGICOS: u64 = 0x02;
    pub const SIN_ENLACES: u64 = 0x04;
    pub const DEBAJO: u64 = 0x08;
    pub const COMO_RAIZ: u64 = 0x10;
    pub const DE_CACHE: u64 = 0x20;
}

/// Enlaces simbólicos seguidos como mucho en una resolución.
const MAX_ENLACES: u32 = 40;

/// Bytes de un nombre como mucho.
const MAX_NOMBRE: usize = 255;

/// Componentes que se le juntan al servicio antes de preguntarle.
const MAX_JUNTOS: usize = 128;

/// Lo que se pide con el último componente.
#[derive(Clone, Copy, Default)]
struct Final {
    /// `abrir::*` y `resolver::ABRIR` del servicio.
    opciones: u32,
    /// Los de un archivo que se crea.
    permisos: u32,
}

enum Fin {
    Lugar { lugar: Lugar, resuelto: Option<Resuelto> },
    /// Existe el directorio y no el último nombre.
    Falta { dir: Lugar, nombre: Vec<u8> },
}

/// Lo que pasó al preguntarle al servicio por los componentes juntados.
enum Vaciado {
    /// `actual` ya es el final de ellos.
    Llego(Option<Resuelto>),
    /// Había un enlace: cambió lo que queda por recorrer.
    Reinicio,
    Falta { nombre: Vec<u8> },
}

/// Las partes de una ruta, sin las vacías.
fn partes(ruta: &[u8]) -> impl DoubleEndedIterator<Item = &[u8]> {
    ruta.split(|b| *b == b'/').filter(|c| !c.is_empty())
}

/// La ruta de `nombre` en `dir`.
pub fn hijo(dir: &[u8], nombre: &[u8]) -> Vec<u8> {
    reales::unir(if dir.is_empty() { b"/" } else { dir }, nombre)
}

/// La ruta del directorio que contiene a `ruta`.
pub fn padre(ruta: &[u8]) -> &[u8] {
    match ruta.iter().rposition(|b| *b == b'/') {
        Some(0) | None => b"/",
        Some(i) => &ruta[..i],
    }
}

/// Lo que queda de `ruta` por debajo de `base`; `None` si no está debajo.
pub fn debajo_de<'a>(ruta: &'a [u8], base: &[u8]) -> Option<&'a [u8]> {
    if base == b"/" || base.is_empty() {
        return Some(ruta.strip_prefix(b"/").unwrap_or(ruta));
    }
    match ruta.strip_prefix(base)? {
        [] => Some(b""),
        [b'/', resto @ ..] => Some(resto),
        _ => None,
    }
}

/// Los montajes de la distribución tal como están.
fn montajes(h: &Hilo) -> Vec<Arc<Montaje>> {
    h.proceso.mundo.montajes.lista.tomar().clone()
}

/// El montaje que se ve en `ruta`.
fn montaje_de<'a>(lista: &'a [Arc<Montaje>], ruta: &[u8]) -> Option<&'a Arc<Montaje>> {
    // El más largo, y de los apilados el último.
    lista.iter().filter(|m| debajo_de(ruta, &m.punto).is_some()).max_by_key(|m| m.punto.len())
}

/// El montaje que se hizo justo en `ruta`.
fn montado_en<'a>(lista: &'a [Arc<Montaje>], ruta: &[u8]) -> Option<&'a Arc<Montaje>> {
    lista.iter().rev().find(|m| m.punto == ruta)
}

/// Si algo está montado en esa ruta (no se puede quitar ni renombrar).
pub fn es_montaje(h: &Hilo, ruta: &[u8]) -> bool {
    montado_en(&montajes(h), ruta).is_some()
}

fn es_real(nodo: &Arc<dyn Nodo>) -> Option<&Real> {
    nodo.como_cualquiera().downcast_ref::<Real>()
}

fn es_nada(nodo: &Arc<dyn Nodo>) -> bool {
    nodo.como_cualquiera().is::<Nada>()
}

/// El lugar de una ruta física (sin enlaces).
fn lugar_de(h: &Hilo, lista: &[Arc<Montaje>], ruta: &[u8]) -> Res<Lugar> {
    let ruta = if ruta.is_empty() { &b"/"[..] } else { ruta };
    let montaje = montaje_de(lista, ruta).ok_or(Errno::ENOENT)?.clone();
    let resto = debajo_de(ruta, &montaje.punto).unwrap_or_default();
    let nodo = if resto.is_empty() {
        montaje.raiz.clone()
    } else if let Some(r) = es_real(&montaje.raiz) {
        r.bajar(resto, None, None)
    } else {
        let mut nodo = montaje.raiz.clone();
        for parte in partes(resto) {
            nodo = nodo.buscar(h, parte)?;
        }
        nodo
    };
    Ok(Lugar { nodo, montaje: Some(montaje), ruta: ruta.to_vec() })
}

struct Paseo<'a> {
    h: &'a Hilo,
    lista: Vec<Arc<Montaje>>,
    cliente: Arc<Cliente>,
    raiz: Lugar,
    /// Hasta donde está comprobado.
    actual: Lugar,
    /// Componentes bajo `actual` (del disco) sin preguntar todavía.
    pendientes: Vec<Vec<u8>>,
    cola: VecDeque<Vec<u8>>,
    /// Directorio de partida, para `RESOLVE_BENEATH`.
    inicio: Vec<u8>,
    restricciones: u64,
    sin_seguir_ultimo: bool,
    exigir_directorio: bool,
    /// `actual` seguro que es un directorio.
    directorio_sabido: bool,
    enlaces: u32,
}

impl<'a> Paseo<'a> {
    fn nuevo(h: &'a Hilo, dirfd: i32, ruta: &[u8], o: Opciones) -> Res<Paseo<'a>> {
        if ruta.is_empty() {
            return Err(Errno::ENOENT);
        }
        let lista = montajes(h);
        let contexto = h.rutas();
        let mut raiz = contexto.raiz.tomar().clone();
        if es_nada(&raiz.nodo) {
            raiz = lugar_de(h, &lista, &raiz.ruta)?;
        }
        let absoluta = ruta.first() == Some(&b'/');
        let desde_base = o.resolver & (restringir::DEBAJO | restringir::COMO_RAIZ) != 0;
        if absoluta && o.resolver & restringir::DEBAJO != 0 {
            return Err(Errno::EXDEV);
        }
        let actual = if absoluta && !desde_base {
            raiz.clone()
        } else if dirfd == ACTUAL {
            let mut a = contexto.actual.tomar().clone();
            if es_nada(&a.nodo) {
                a = lugar_de(h, &lista, &a.ruta)?;
            }
            a
        } else {
            directorio_de(h, dirfd)?
        };
        if o.resolver & restringir::COMO_RAIZ != 0 {
            raiz = actual.clone();
        }
        let exigir_directorio = ruta.last() == Some(&b'/') || ruta == b"." || ruta.ends_with(b"/.");
        Ok(Paseo {
            h,
            lista,
            cliente: h.credenciales().archivos.clone(),
            raiz,
            inicio: actual.ruta.clone(),
            actual,
            pendientes: Vec::new(),
            cola: partes(ruta).map(<[u8]>::to_vec).collect(),
            restricciones: o.resolver,
            sin_seguir_ultimo: o.sin_seguir_ultimo,
            exigir_directorio,
            directorio_sabido: true,
            enlaces: 0,
        })
    }

    fn seguir_ultimo(&self) -> bool {
        !self.sin_seguir_ultimo || self.exigir_directorio
    }

    /// La ruta de `actual` más lo pendiente.
    fn ruta_total(&self) -> Vec<u8> {
        self.pendientes.iter().fold(self.actual.ruta.clone(), |r, p| hijo(&r, p))
    }

    fn comprobar_cruce(&self, destino: Option<&Arc<Montaje>>) -> Res<()> {
        let cambia = self.actual.montaje.as_ref().map(|m| m.id) != destino.map(|m| m.id);
        if cambia && self.restricciones & restringir::SIN_CRUZAR != 0 {
            return Err(Errno::EXDEV);
        }
        Ok(())
    }

    fn contar_enlace(&mut self) -> Res<()> {
        self.enlaces += 1;
        if self.enlaces > MAX_ENLACES || self.restricciones & restringir::SIN_ENLACES != 0 {
            return Err(Errno::ELOOP);
        }
        Ok(())
    }

    /// El destino de un enlace entra delante de lo que queda.
    fn meter_destino(&mut self, destino: &[u8]) -> Res<()> {
        if destino.is_empty() {
            return Err(Errno::ENOENT);
        }
        if destino.first() == Some(&b'/') {
            if self.restricciones & restringir::DEBAJO != 0 {
                return Err(Errno::EXDEV);
            }
            self.comprobar_cruce(self.raiz.montaje.as_ref())?;
            self.actual = self.raiz.clone();
        }
        if self.cola.is_empty() && destino.last() == Some(&b'/') {
            self.exigir_directorio = true;
        }
        for parte in partes(destino).rev() {
            self.cola.push_front(parte.to_vec());
        }
        Ok(())
    }

    /// Le pregunta al servicio por lo pendiente. `pedido` = es el final de la
    /// ruta.
    fn vaciar(&mut self, pedido: Option<Final>) -> Res<Vaciado> {
        let actual = self.actual.nodo.clone();
        let Some(real) = es_real(&actual) else { return Ok(Vaciado::Llego(None)) };
        if self.pendientes.is_empty() {
            // Ya comprobado; solo hay que preguntar si se quiere abrirlo o
            // saber que es un directorio.
            let pregunta =
                pedido.is_some_and(|p| p.opciones != 0 || self.exigir_directorio && !self.directorio_sabido);
            if !pregunta {
                return Ok(Vaciado::Llego(None));
            }
        }
        let juntos = self.pendientes.join(&b'/');
        let (base, ruta) = if juntos.is_empty() {
            let (base, ruta) = real.base(&self.cliente);
            (base, ruta.to_vec())
        } else {
            real.dentro(&self.cliente, &juntos)
        };
        let prefijo = partes(&ruta).count().saturating_sub(self.pendientes.len());
        let p = pedido.unwrap_or_default();
        let r = self.cliente.resolver(base, &ruta, p.opciones, p.permisos).map_err(reales::errno)?;
        match r.codigo {
            resolver_s::ENLACE => {
                // Cuál de los pendientes es el enlace (0 = el propio `actual`,
                // que solo puede serlo si es el final).
                let k = usize::try_from(r.recorridos).ok().and_then(|n| n.checked_sub(prefijo)).unwrap_or(0);
                let n = self.pendientes.len();
                if k > n || (k == 0 && n != 0) {
                    return Err(Errno::ENOENT);
                }
                if pedido.is_some() && k == n && !self.seguir_ultimo() {
                    self.llegar(real, &juntos, &r);
                    return Ok(Vaciado::Llego(Some(r)));
                }
                if k == 0 {
                    return Err(Errno::ENOENT);
                }
                self.contar_enlace()?;
                let mut resto: Vec<Vec<u8>> = self.pendientes.split_off(k);
                self.pendientes.truncate(k - 1);
                if !self.pendientes.is_empty() {
                    self.bajar_pendientes(real);
                }
                while let Some(parte) = resto.pop() {
                    self.cola.push_front(parte);
                }
                self.meter_destino(&r.destino)?;
                Ok(Vaciado::Reinicio)
            }
            resolver_s::FALTA => {
                if pedido.is_none() {
                    return Err(Errno::ENOENT);
                }
                let nombre = self.pendientes.pop().ok_or(Errno::ENOENT)?;
                if !self.pendientes.is_empty() {
                    self.bajar_pendientes(real);
                }
                Ok(Vaciado::Falta { nombre })
            }
            _ => {
                if (pedido.is_none() || self.exigir_directorio) && r.atributos.tipo != TipoNodo::Directorio {
                    // Con el archivo ya abierto, se cierra.
                    if r.manija != 0 {
                        let _ = self.cliente.cerrar(r.manija);
                    }
                    return Err(Errno::ENOTDIR);
                }
                self.llegar(real, &juntos, &r);
                Ok(Vaciado::Llego(Some(r)))
            }
        }
    }

    /// `actual` (que es `real`) baja por los pendientes, que son directorios.
    fn bajar_pendientes(&mut self, real: &Real) {
        self.actual.ruta = self.ruta_total();
        self.actual.nodo = real.bajar(&self.pendientes.join(&b'/'), None, None);
        self.pendientes.clear();
    }

    /// `actual` (que es `real`) pasa a ser lo que el servicio encontró en
    /// `juntos`.
    fn llegar(&mut self, real: &Real, juntos: &[u8], r: &Resuelto) {
        let ruta = self.ruta_total();
        // El archivo abierto, si lo hay, se lo queda `reales::abrir_resuelto`.
        let estado = reales::estado_desde(&r.atributos, r.volumen);
        let nodo: Arc<dyn Nodo> = if r.codigo == resolver_s::ENLACE {
            real.bajar(juntos, Some(estado), Some(r.destino.clone()))
        } else if self.pendientes.is_empty() {
            self.actual.nodo.clone()
        } else {
            real.bajar(juntos, Some(estado), None)
        };
        self.actual.nodo = nodo;
        self.actual.ruta = ruta;
        self.directorio_sabido = r.atributos.tipo == TipoNodo::Directorio;
        self.pendientes.clear();
    }

    /// Comprueba lo pendiente antes de seguir con `c`. `None` = había un
    /// enlace: su destino quedó en la cola delante de `c`.
    fn vaciar_antes_de(&mut self, c: Vec<u8>) -> Res<Option<Vec<u8>>> {
        self.cola.push_front(c);
        Ok(match self.vaciar(None)? {
            Vaciado::Reinicio => None,
            _ => self.cola.pop_front(),
        })
    }

    /// El directorio que contiene a `actual`: por la apertura de la que se
    /// bajó, o por su ruta si no se bajó de ninguna o ahí empieza un montaje.
    fn arriba(&self) -> Res<Lugar> {
        let ruta = padre(&self.actual.ruta);
        if montado_en(&self.lista, &self.actual.ruta).is_none()
            && let Some(nodo) = es_real(&self.actual.nodo).and_then(Real::subir)
        {
            return Ok(Lugar { nodo, montaje: self.actual.montaje.clone(), ruta: ruta.to_vec() });
        }
        lugar_de(self.h, &self.lista, ruta)
    }

    /// Un componente en un sistema que no es del disco. `Some` = la ruta
    /// termina aquí.
    fn paso(&mut self, nombre: Vec<u8>) -> Res<Option<Fin>> {
        let ultimo = self.cola.is_empty();
        let nodo = match self.actual.nodo.buscar(self.h, &nombre) {
            Ok(n) => n,
            Err(Errno::ENOENT) if ultimo => {
                return Ok(Some(Fin::Falta { dir: self.actual.clone(), nombre }));
            }
            Err(e) => return Err(e),
        };
        let ruta = hijo(&self.actual.ruta, &nombre);
        if !ultimo || self.seguir_ultimo() {
            if let Some(lugar) = nodo.seguir(self.h) {
                if self.restricciones & restringir::SIN_ENLACES_MAGICOS != 0 {
                    return Err(Errno::ELOOP);
                }
                self.contar_enlace()?;
                let lugar = lugar?;
                self.comprobar_cruce(lugar.montaje.as_ref())?;
                if self.restricciones & (restringir::DEBAJO | restringir::COMO_RAIZ) != 0 {
                    return Err(Errno::EXDEV);
                }
                self.actual = lugar;
                self.directorio_sabido = false;
                return Ok(None);
            }
            if nodo.estado(self.h)?.es(modo::ENLACE) {
                self.contar_enlace()?;
                let destino = nodo.leer_enlace(self.h)?;
                self.meter_destino(&destino)?;
                return Ok(None);
            }
        }
        self.actual.nodo = nodo;
        self.actual.ruta = ruta;
        self.directorio_sabido = false;
        Ok(None)
    }

    fn andar(mut self, pedido: Final) -> Res<Fin> {
        loop {
            while let Some(c) = self.cola.pop_front() {
                if c == b"." {
                    continue;
                }
                if c == b".." {
                    if self.vaciar_antes_de(c)?.is_none() {
                        continue;
                    }
                    if self.restricciones & restringir::DEBAJO != 0 && self.actual.ruta == self.inicio {
                        return Err(Errno::EXDEV);
                    }
                    if self.actual.ruta != self.raiz.ruta {
                        // `..` en un archivo no existe.
                        if es_real(&self.actual.nodo).is_none() && !self.actual.nodo.estado(self.h)?.es(modo::DIRECTORIO) {
                            return Err(Errno::ENOTDIR);
                        }
                        let arriba = self.arriba()?;
                        self.comprobar_cruce(arriba.montaje.as_ref())?;
                        self.actual = arriba;
                        self.directorio_sabido = true;
                    }
                    continue;
                }
                if c.len() > MAX_NOMBRE {
                    return Err(Errno::ENAMETOOLONG);
                }
                let ruta = hijo(&self.ruta_total(), &c);
                if let Some(m) = montado_en(&self.lista, &ruta).cloned() {
                    if self.vaciar_antes_de(c)?.is_none() {
                        continue;
                    }
                    self.comprobar_cruce(Some(&m))?;
                    self.actual = Lugar { nodo: m.raiz.clone(), montaje: Some(m), ruta };
                    self.directorio_sabido = false;
                    continue;
                }
                if es_real(&self.actual.nodo).is_some() {
                    let c = if self.pendientes.len() >= MAX_JUNTOS {
                        match self.vaciar_antes_de(c)? {
                            Some(c) => c,
                            None => continue,
                        }
                    } else {
                        c
                    };
                    self.pendientes.push(c);
                    continue;
                }
                if let Some(fin) = self.paso(c)? {
                    return Ok(fin);
                }
            }
            // En un montaje de solo lectura no se le pide al servicio nada que
            // escriba: se mira y se rechaza aquí.
            const ESCRIBE: u32 = abrir_s::CREAR | abrir_s::TRUNCAR | abrir_s::ESCRIBIR;
            let solo_lectura =
                pedido.opciones & ESCRIBE != 0 && self.actual.montaje.as_ref().is_some_and(|m| m.solo_lectura);
            let ahora = if solo_lectura { Final::default() } else { pedido };
            match self.vaciar(Some(ahora))? {
                Vaciado::Reinicio => {}
                Vaciado::Falta { nombre } => {
                    if solo_lectura && pedido.opciones & abrir_s::CREAR != 0 {
                        return Err(Errno::EROFS);
                    }
                    return Ok(Fin::Falta { dir: self.actual, nombre });
                }
                Vaciado::Llego(resuelto) => {
                    if solo_lectura {
                        if pedido.opciones & abrir_s::EXCLUSIVO != 0 {
                            return Err(Errno::EEXIST);
                        }
                        if resuelto.as_ref().is_some_and(|r| r.atributos.tipo == TipoNodo::Directorio) {
                            return Err(Errno::EISDIR);
                        }
                        return Err(Errno::EROFS);
                    }
                    if resuelto.is_none()
                        && self.exigir_directorio
                        && es_real(&self.actual.nodo).is_none()
                        && !self.actual.nodo.estado(self.h)?.es(modo::DIRECTORIO)
                    {
                        return Err(Errno::ENOTDIR);
                    }
                    return Ok(Fin::Lugar { lugar: self.actual, resuelto });
                }
            }
        }
    }
}

/// El directorio de un descriptor.
fn directorio_de(h: &Hilo, dirfd: i32) -> Res<Lugar> {
    let abierto = h.descriptores().obtener(dirfd)?;
    let lugar = abierto.lugar.clone().ok_or(Errno::ENOTDIR)?;
    let es_directorio = match abierto.archivo.como_cualquiera().downcast_ref::<reales::RealAbierto>() {
        Some(r) => r.es_directorio(),
        None => lugar.nodo.estado(h)?.es(modo::DIRECTORIO),
    };
    if !es_directorio {
        return Err(Errno::ENOTDIR);
    }
    Ok(lugar)
}

/// Lo que nombra `ruta` desde `dirfd`.
pub fn resolver(h: &Hilo, dirfd: i32, ruta: &[u8], o: Opciones) -> Res<Lugar> {
    if o.resolver & restringir::DE_CACHE != 0 {
        return Err(Errno::EAGAIN);
    }
    if ruta.is_empty() && o.vacia {
        return lugar_de_descriptor(h, dirfd);
    }
    match Paseo::nuevo(h, dirfd, ruta, o)?.andar(Final::default())? {
        Fin::Lugar { lugar, .. } => Ok(lugar),
        Fin::Falta { .. } => Err(Errno::ENOENT),
    }
}

/// El lugar de lo abierto en `fd` (o el directorio actual con `AT_FDCWD`); lo
/// que no tiene nombre (una tubería) se da como un nodo suelto.
pub fn lugar_de_descriptor(h: &Hilo, fd: i32) -> Res<Lugar> {
    if fd == ACTUAL {
        let mut a = h.rutas().actual.tomar().clone();
        if es_nada(&a.nodo) {
            a = lugar_de(h, &montajes(h), &a.ruta)?;
        }
        return Ok(a);
    }
    let abierto = h.descriptores().obtener(fd)?;
    Ok(match &abierto.lugar {
        Some(l) => l.clone(),
        None => {
            let ruta = abierto.archivo.nombre().into_bytes();
            Lugar { nodo: Arc::new(DeAbierto(abierto)), montaje: None, ruta }
        }
    })
}

/// El directorio que contiene (o contendría) `ruta`, y su último nombre (sin
/// las `/` del final; puede ser `.`, `..` o vacío si es la raíz).
pub fn resolver_padre(h: &Hilo, dirfd: i32, ruta: &[u8]) -> Res<(Lugar, Vec<u8>)> {
    let (dir, nombre) = partir(ruta)?;
    let lugar = resolver(h, dirfd, dir, Opciones::default())?;
    Ok((lugar, nombre.to_vec()))
}

/// Parte `ruta` en la de su directorio y su último nombre, sin resolver nada.
pub fn partir(ruta: &[u8]) -> Res<(&[u8], &[u8])> {
    if ruta.is_empty() {
        return Err(Errno::ENOENT);
    }
    let fin = ruta.iter().rposition(|b| *b != b'/').map(|i| i + 1).unwrap_or(0);
    let corto = &ruta[..fin];
    let (dir, nombre): (&[u8], &[u8]) = match corto.iter().rposition(|b| *b == b'/') {
        Some(i) => (&ruta[..=i], &corto[i + 1..]),
        // Solo barras: la raíz.
        None if corto.is_empty() => (b"/", b""),
        None => (b"./", corto),
    };
    if nombre.len() > MAX_NOMBRE {
        return Err(Errno::ENAMETOOLONG);
    }
    Ok((dir, nombre))
}

/// Si lo pedido escribe.
fn escribe(banderas: u32) -> bool {
    banderas & o::MODO != o::SOLO_LEER || banderas & o::TRUNCAR != 0
}

/// `openat` completo; no pone el descriptor.
pub fn abrir(h: &Hilo, dirfd: i32, ruta: &[u8], banderas: u32, modo_pedido: u32) -> Res<Arc<Abierto>> {
    abrir_con(h, dirfd, ruta, banderas, modo_pedido, 0)
}

/// `openat2`: con restricciones `RESOLVE_*`.
pub fn abrir_con(
    h: &Hilo,
    dirfd: i32,
    ruta: &[u8],
    banderas: u32,
    modo_pedido: u32,
    restricciones: u64,
) -> Res<Arc<Abierto>> {
    if restricciones & restringir::DE_CACHE != 0 {
        return Err(Errno::EAGAIN);
    }
    let mascara = h.rutas().mascara.load(Ordering::Relaxed);
    let permisos = modo_pedido & 0o7777 & !mascara;
    let solo_ruta = banderas & o::RUTA != 0;
    if !solo_ruta && banderas & o::TEMPORAL == o::TEMPORAL {
        return abrir_sin_nombre(h, dirfd, ruta, banderas, permisos, restricciones);
    }
    let crear = !solo_ruta && banderas & o::CREAR != 0;
    if crear && banderas & o::DIRECTORIO != 0 {
        return Err(Errno::EINVAL);
    }
    let exclusivo = crear && banderas & o::EXCLUSIVO != 0;
    let opciones = Opciones {
        sin_seguir_ultimo: exclusivo || banderas & o::SIN_SEGUIR != 0,
        vacia: false,
        resolver: restricciones,
    };
    let mut pedido = Final { opciones: resolver_s::ABRIR | reales::opciones_de(banderas), permisos };
    if crear {
        pedido.opciones |= abrir_s::CREAR;
    }
    if exclusivo {
        pedido.opciones |= abrir_s::EXCLUSIVO;
    }
    let paseo = Paseo::nuevo(h, dirfd, ruta, opciones)?;
    if crear && paseo.exigir_directorio {
        return Err(Errno::EISDIR);
    }
    let cliente = paseo.cliente.clone();
    let mut creado = false;
    let (archivo, lugar): (Arc<dyn Archivo>, Lugar) = match paseo.andar(pedido)? {
        Fin::Falta { dir, nombre } => {
            if !crear {
                return Err(Errno::ENOENT);
            }
            // En el disco lo crea el servicio al preguntar: aquí solo llegan
            // los demás sistemas.
            solo_lectura(&dir)?;
            let nodo = dir.nodo.crear(h, &nombre, modo::REGULAR | permisos, 0)?;
            let lugar = Lugar { nodo: nodo.clone(), montaje: dir.montaje.clone(), ruta: hijo(&dir.ruta, &nombre) };
            creado = true;
            (nodo.abrir(h, banderas & !(o::CREAR | o::EXCLUSIVO | o::TRUNCAR))?, lugar)
        }
        Fin::Lugar { mut lugar, resuelto: Some(r) } => {
            creado = r.codigo == resolver_s::CREADO;
            if r.codigo == resolver_s::ENLACE {
                if exclusivo {
                    return Err(Errno::EEXIST);
                }
                if banderas & o::DIRECTORIO != 0 {
                    return Err(Errno::ENOTDIR);
                }
                if !solo_ruta {
                    return Err(Errno::ELOOP);
                }
                (Arc::new(reales::SoloRuta { nodo: lugar.nodo.clone() }), lugar)
            } else {
                if crear && r.atributos.tipo == TipoNodo::Directorio {
                    if r.manija != 0 {
                        let _ = cliente.cerrar(r.manija);
                    }
                    return Err(Errno::EISDIR);
                }
                let encontrado = lugar.nodo.clone();
                let real = es_real(&encontrado).ok_or(Errno::ENOENT)?;
                let (archivo, nodo) = reales::abrir_resuelto(h, &cliente, &r, real, banderas)?;
                lugar.nodo = nodo;
                (archivo, lugar)
            }
        }
        Fin::Lugar { lugar, resuelto: None } => {
            if exclusivo {
                return Err(Errno::EEXIST);
            }
            // Los aparatos y las tuberías no escriben en el sistema que los
            // nombra.
            if !solo_ruta && (escribe(banderas) || banderas & o::TRUNCAR != 0) && lugar.nodo.estado(h)?.es(modo::REGULAR)
            {
                solo_lectura(&lugar)?;
            }
            (abrir_nodo(h, &lugar.nodo, banderas)?, lugar)
        }
    };
    let carpeta = padre(&lugar.ruta);
    let nombre = debajo_de(&lugar.ruta, carpeta).unwrap_or_default();
    if creado {
        avisar(&h.proceso.mundo, carpeta, nombre, en::CREADO, 0);
    }
    if !solo_ruta {
        avisar(&h.proceso.mundo, carpeta, nombre, en::ABIERTO, 0);
        if banderas & o::TRUNCAR != 0 && !creado {
            avisar(&h.proceso.mundo, carpeta, nombre, en::MODIFICADO, 0);
        }
    }
    Ok(Abierto::nuevo(archivo, banderas, Some(lugar)))
}

/// Abre un nodo ya encontrado.
fn abrir_nodo(h: &Hilo, nodo: &Arc<dyn Nodo>, banderas: u32) -> Res<Arc<dyn Archivo>> {
    let estado = nodo.estado(h)?;
    let solo_ruta = banderas & o::RUTA != 0;
    if banderas & o::DIRECTORIO != 0 && !estado.es(modo::DIRECTORIO) {
        return Err(Errno::ENOTDIR);
    }
    if solo_ruta {
        return Ok(Arc::new(reales::SoloRuta { nodo: nodo.clone() }));
    }
    if estado.es(modo::ENLACE) {
        return Err(Errno::ELOOP);
    }
    if estado.es(modo::DIRECTORIO) && (escribe(banderas) || banderas & o::CREAR != 0) {
        return Err(Errno::EISDIR);
    }
    nodo.clone().abrir(h, banderas & !(o::CREAR | o::EXCLUSIVO))
}

/// `EROFS` si el lugar está en un montaje de solo lectura.
fn solo_lectura(lugar: &Lugar) -> Res<()> {
    if lugar.montaje.as_ref().is_some_and(|m| m.solo_lectura) {
        return Err(Errno::EROFS);
    }
    Ok(())
}

/// `O_TMPFILE`: un archivo sin nombre en un directorio.
fn abrir_sin_nombre(
    h: &Hilo,
    dirfd: i32,
    ruta: &[u8],
    banderas: u32,
    permisos: u32,
    restricciones: u64,
) -> Res<Arc<Abierto>> {
    if banderas & o::MODO == o::SOLO_LEER || banderas & o::CREAR != 0 {
        return Err(Errno::EINVAL);
    }
    let dir = resolver(h, dirfd, ruta, Opciones { resolver: restricciones, ..Opciones::default() })?;
    solo_lectura(&dir)?;
    let mut lugar = dir.clone();
    lugar.ruta = hijo(&dir.ruta, b"#sin-nombre");
    let archivo: Arc<dyn Archivo> = if let Some(real) = es_real(&dir.nodo) {
        let cliente = h.credenciales().archivos.clone();
        let (base, r) = real.base(&cliente);
        // Aquí el servicio no acepta la ruta vacía.
        let r = if r.is_empty() { &b"."[..] } else { r };
        let (manija, atributos) = cliente.crear_sin_nombre(base, r, permisos).map_err(reales::errno)?;
        let volumen = cliente.resolver(manija, b"", 0, 0).map_err(reales::errno)?.volumen;
        let r = Resuelto {
            codigo: resolver_s::LLEGO,
            recorridos: 0,
            volumen,
            atributos,
            manija,
            destino: Vec::new(),
        };
        let (archivo, nodo) = reales::abrir_resuelto(h, &cliente, &r, real, banderas & !o::DIRECTORIO)?;
        lugar.nodo = nodo;
        archivo
    } else {
        let nodo = super::memoria_temporal::sin_nombre(h, &dir.nodo, permisos)?;
        lugar.nodo = nodo.clone();
        nodo.abrir(h, banderas & o::MODO)?
    };
    Ok(Abierto::nuevo(archivo, banderas & !o::DIRECTORIO, Some(lugar)))
}

/// Tras cambiar de nombre `viejo` por `nuevo` (rutas de la distribución): los
/// directorios actuales, las raíces y los montajes que estaban debajo lo
/// siguen.
pub fn renombrado(h: &Hilo, viejo: &[u8], nuevo: &[u8]) {
    let mover = |ruta: &[u8]| debajo_de(ruta, viejo).map(|r| if r.is_empty() { nuevo.to_vec() } else { hijo(nuevo, r) });
    let mut vistos: Vec<*const ContextoRutas> = Vec::new();
    for p in crate::proceso::TABLA.todos() {
        if !Arc::ptr_eq(&p.mundo, &h.proceso.mundo) {
            continue;
        }
        for hilo in p.hilos() {
            let contexto = hilo.rutas();
            if vistos.contains(&Arc::as_ptr(&contexto)) {
                continue;
            }
            vistos.push(Arc::as_ptr(&contexto));
            for lugar in [&contexto.raiz, &contexto.actual] {
                let mut l = lugar.tomar();
                if let Some(ruta) = mover(&l.ruta) {
                    l.ruta = ruta;
                }
            }
        }
    }
    let mut lista = h.proceso.mundo.montajes.lista.tomar();
    for m in lista.iter_mut() {
        if let Some(punto) = mover(&m.punto) {
            let mut nuevo_montaje = (**m).clone();
            nuevo_montaje.punto = punto;
            *m = Arc::new(nuevo_montaje);
        }
    }
}

/// Algo abierto sin nombre, visto como nodo (`AT_EMPTY_PATH` sobre una tubería
/// o un socket).
struct DeAbierto(Arc<Abierto>);

impl Nodo for DeAbierto {
    fn estado(&self, h: &Hilo) -> Res<Estado> {
        self.0.archivo.estado(h)
    }
    fn abrir(self: Arc<Self>, _h: &Hilo, _banderas: u32) -> Res<Arc<dyn Archivo>> {
        Ok(self.0.archivo.clone())
    }
    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

/// Nodo sin nada: el lugar de lo que todavía no tiene raíz.
pub struct Nada;

impl Nodo for Nada {
    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Err(Errno::ENOENT)
    }
    fn abrir(self: Arc<Self>, _h: &Hilo, _banderas: u32) -> Res<Arc<dyn Archivo>> {
        Err(Errno::ENOENT)
    }
    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}
