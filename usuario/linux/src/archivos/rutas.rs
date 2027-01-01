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
//! nombre pudo cambiar (E-289). `..` desde el propio directorio abierto va por la
//! ruta donde se cree que está, y la siguiente pregunta al servicio lleva la
//! comprobación de que sigue ahí (`Sitio`); si se movió, se le pregunta dónde
//! está y se empieza de nuevo con esa ruta.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicU32, Ordering};

use archivos::cliente::{self, Resuelto};
use archivos::protocolo::{abrir as abrir_s, resolver as resolver_s};
use biblioteca::sinc::Mutex;
use comun::archivos::TipoNodo;

use super::montajes::{self, Montaje, Montajes, montado_en, montaje_de};
use super::reales::{self, Manija, Real};
use crate::archivo::{Abierto, Archivo, CambioEstado, Estado, Nodo, modo, o};
use crate::descriptores::Tabla;
use crate::errno::{Errno, Res};
use crate::eventos::avisos_archivos::{avisar_de, en};
use crate::hilo::Hilo;
use crate::procesos::espacios::EspacioUsuario;
use crate::procesos::landlock::{self, Dominio};
use crate::sistema::Credenciales;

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
    /// El último cambio de los montajes que `ruta`, `montaje` y `nodo` ya tienen
    /// en cuenta (`Montajes::numero`).
    pub al_dia: u64,
}

impl Lugar {
    fn conjunto(&self) -> Option<Arc<Montajes>> {
        self.montaje.as_ref()?.conjunto.upgrade()
    }

    /// Aplica los cambios que le falten, cada uno una sola vez. Puede hablarle al
    /// servicio: sin los candados de los montajes ni de otro lugar.
    pub fn corregir(&mut self) {
        let Some(conjunto) = self.conjunto() else { return };
        let (ultimo, faltan) = conjunto.cambios_desde(self.al_dia);
        if faltan.as_ref().is_some_and(Vec::is_empty) {
            return;
        }
        let nodo = self.nodo.clone();
        match &faltan {
            Some(cambios) => cambios.iter().for_each(|c| c.aplicar(self)),
            // Se quedó tan atrás que ya no están los que le faltan.
            None => {
                let id = self.montaje.as_ref().map(|m| m.id);
                let actual = conjunto.lista.tomar().iter().find(|m| Some(m.id) == id).cloned();
                if actual.is_some() {
                    self.montaje = actual;
                }
            }
        }
        self.al_dia = ultimo;
        // Pudo abrirse entre un cambio de nombre y su anotación, o tras volver a
        // usarse el nombre viejo: si le toca, quien lo sabe es el servicio.
        if faltan.is_none() || !Arc::ptr_eq(&nodo, &self.nodo) {
            self.reencontrar();
        }
    }

    /// Es un directorio que ya no tiene nombre.
    pub fn borrado(&self, h: &Hilo) -> bool {
        self.nodo.estado(h).is_ok_and(|e| e.enlaces == 0)
    }

    /// Si está abierto en el servicio, él dice dónde está ahora.
    fn reencontrar(&mut self) {
        if let Some((nodo, ruta)) = self.hallar() {
            self.nodo = nodo;
            self.ruta = ruta;
        }
    }

    /// Su nodo y su ruta de ahora, según el servicio. `None` si no está abierto
    /// ahí o ya no está en su montaje.
    fn hallar(&self) -> Option<(Arc<Real>, Vec<u8>)> {
        let m = self.montaje.as_ref()?;
        let a = es_real(&self.nodo).and_then(Real::abierto)?;
        // Desde la raíz del montaje: su apertura si es de la misma conexión.
        let raiz = es_real(&m.raiz).and_then(Real::abierto).filter(|r| Arc::ptr_eq(&r.cliente, &a.cliente));
        let (base, ruta) = raiz.map_or((0, &m.dentro[..]), |r| (r.id, &b""[..]));
        let resto = a.cliente.ubicar(a.id, base, ruta).ok()?;
        Some((Real::con(reales::unir(&m.dentro, &resto), Some(a.clone())), reales::unir(&m.punto, &resto)))
    }
}

/// El mismo lugar, abierto como punto de partida si es del disco, y con su ruta
/// de ahora: lo que se compruebe de él y lo que se haga después es de lo mismo,
/// aunque entre tanto cambien los nombres. `lugar` ya no tiene enlaces.
pub fn sostener(h: &Hilo, lugar: &Lugar) -> Res<Lugar> {
    let mut l = lugar.clone();
    l.corregir();
    let Some(real) = es_real(&l.nodo) else { return Ok(l) };
    if real.abierto().is_none() {
        let c = h.credenciales();
        let (base, ruta) = real.base(&c);
        let opciones = resolver_s::ABRIR | resolver_s::PUNTO | abrir_s::NO_SEGUIR;
        let r = c.archivos.resolver(base, ruta, opciones, 0).map_err(reales::errno)?;
        let manija = (r.manija != 0).then(|| Manija::nueva(c.archivos.clone(), r.manija));
        // Un enlace en medio: ya no es la ruta que se encontró.
        if r.codigo == resolver_s::FALTA || r.codigo == resolver_s::ENLACE && r.recorridos < partes(ruta).count() as u64 {
            return Err(Errno::ENOENT);
        }
        if manija.is_some() {
            let nodo = Real::con(real.ruta().to_vec(), manija);
            l.nodo = nodo;
        }
    }
    l.reencontrar();
    Ok(l)
}

/// Dónde está ahora un directorio que se sostiene; `None` si ya lo quitaron o
/// salió de su montaje. Es un viaje, si no es la raíz de un montaje.
pub fn donde_esta(h: &Hilo, lugar: &Lugar) -> Option<Lugar> {
    if lugar.montaje.as_ref()?.punto == lugar.ruta {
        return Some(lugar.clone());
    }
    if es_real(&lugar.nodo).is_none() {
        return lugar.nodo.estado(h).is_ok_and(|e| e.enlaces != 0).then(|| lugar.clone());
    }
    let (nodo, ruta) = lugar.hallar()?;
    Some(Lugar { nodo, ruta, ..lugar.clone() })
}

/// Una copia del lugar guardado en `m`, puesto al día.
pub fn al_corriente(m: &Mutex<Lugar>) -> Lugar {
    let antes = m.tomar().clone();
    if antes.conjunto().is_none_or(|c| c.numero() == antes.al_dia) {
        return antes;
    }
    let mut ahora = antes.clone();
    ahora.corregir();
    guardar(m, &antes, &ahora);
    ahora
}

/// Cambia el lugar guardado en `m`, que era `antes`, por `ahora`.
fn guardar(m: &Mutex<Lugar>, antes: &Lugar, ahora: &Lugar) {
    // Otro pudo corregirlo o cambiarlo entre tanto: entonces vale lo suyo.
    let mut guardado = m.tomar();
    let mismo = guardado.al_dia == antes.al_dia && Arc::ptr_eq(&guardado.nodo, &antes.nodo);
    let viejo = mismo.then(|| core::mem::replace(&mut *guardado, ahora.clone()));
    // Fuera del candado: puede cerrar algo en el servicio.
    drop(guardado);
    drop(viejo);
}

/// Como `al_corriente`, preguntándole además al servicio: también lo pudo mover
/// un programa de Nuvarok. Es un viaje.
fn preguntado(m: &Mutex<Lugar>) -> Lugar {
    let antes = al_corriente(m);
    // La raíz de un montaje está donde él.
    if antes.montaje.as_ref().is_none_or(|x| x.punto == antes.ruta) {
        return antes;
    }
    let mut ahora = antes.clone();
    ahora.reencontrar();
    if ahora.ruta != antes.ruta {
        guardar(m, &antes, &ahora);
    }
    ahora
}

/// Un directorio que cambió de nombre: su ruta de antes y la de ahora.
pub type Par = (Vec<u8>, Vec<u8>);

/// La ruta que le queda a `ruta` tras cambiar de nombre esos directorios a la
/// vez; `None` si no estaba debajo de ninguno.
pub fn trasladar(ruta: &[u8], pares: &[Par]) -> Option<Vec<u8>> {
    let suyos = pares.iter().filter_map(|(viejo, nuevo)| Some((viejo.len(), nuevo, debajo_de(ruta, viejo)?)));
    suyos.max_by_key(|x| x.0).map(|(_, nuevo, resto)| reales::unir(nuevo, resto))
}

/// Espacio de montajes, raíz, directorio actual y `umask`. Se comparten con
/// `CLONE_FS`; quien cambia de espacio de montajes deja de compartirlos.
///
/// Un lugar con [`Nada`] por nodo se busca por su ruta: así se arma el primer
/// contexto de un proceso.
pub struct ContextoRutas {
    pub montajes: Arc<Montajes>,
    raiz: Mutex<Lugar>,
    actual: Mutex<Lugar>,
    pub mascara: AtomicU32,
}

impl ContextoRutas {
    /// El de un proceso nuevo: la raíz de su distribución y `actual` como
    /// directorio.
    pub fn inicial(montajes: &Arc<Montajes>, actual: &[u8]) -> Arc<ContextoRutas> {
        let (lista, al_dia) = montajes.foto();
        let lugar = |ruta: &[u8]| {
            let montaje = montaje_de(&lista, ruta).cloned();
            Lugar { nodo: Arc::new(Nada), montaje, ruta: ruta.to_vec(), al_dia }
        };
        Arc::new(ContextoRutas {
            montajes: montajes.clone(),
            raiz: Mutex::new(lugar(b"/")),
            actual: Mutex::new(lugar(actual)),
            mascara: AtomicU32::new(0o022),
        })
    }

    /// La raíz del proceso, donde está ahora.
    pub fn raiz(&self) -> Lugar {
        al_corriente(&self.raiz)
    }

    /// El directorio actual, donde está ahora.
    pub fn actual(&self) -> Lugar {
        al_corriente(&self.actual)
    }

    /// `raiz`, preguntando dónde está (`getcwd`, `/proc/<pid>/root`).
    pub fn raiz_preguntada(&self) -> Lugar {
        preguntado(&self.raiz)
    }

    /// `actual`, preguntando dónde está (`getcwd`, `/proc/<pid>/cwd`).
    pub fn actual_preguntado(&self) -> Lugar {
        preguntado(&self.actual)
    }

    pub fn fijar_raiz(&self, lugar: Lugar) {
        let viejo = core::mem::replace(&mut *self.raiz.tomar(), lugar);
        // Fuera del candado: puede cerrar algo en el servicio.
        drop(viejo);
    }

    pub fn fijar_actual(&self, lugar: Lugar) {
        let viejo = core::mem::replace(&mut *self.actual.tomar(), lugar);
        drop(viejo);
    }

    pub fn copiar(&self) -> Arc<ContextoRutas> {
        Arc::new(ContextoRutas {
            montajes: self.montajes.clone(),
            raiz: Mutex::new(self.raiz.tomar().clone()),
            actual: Mutex::new(self.actual.tomar().clone()),
            mascara: AtomicU32::new(self.mascara.load(Ordering::Relaxed)),
        })
    }
}

impl ContextoRutas {
    /// Una copia con su propio espacio de montajes (`CLONE_NEWNS`), en los mismos
    /// lugares.
    pub fn aparte(&self, espacio: u64, dueno: Option<Arc<EspacioUsuario>>) -> Arc<ContextoRutas> {
        let turno = RENOMBRANDO.tomar();
        let (raiz, actual) = (self.raiz(), self.actual());
        let (montajes, copias) = self.montajes.copiar(espacio, dueno);
        drop(turno);
        let alla = |mut l: Lugar| {
            if let Some(m) = l.montaje.as_ref().and_then(|m| copias.get(&m.id)) {
                l.montaje = Some(m.clone());
                l.al_dia = 0;
            }
            Mutex::new(l)
        };
        let mascara = AtomicU32::new(self.mascara.load(Ordering::Relaxed));
        Arc::new(ContextoRutas { montajes, raiz: alla(raiz), actual: alla(actual), mascara })
    }

    /// El de quien entra en un espacio de montajes que ya existe (`setns`).
    pub fn en(&self, montajes: &Arc<Montajes>) -> Arc<ContextoRutas> {
        let nuevo = ContextoRutas::inicial(montajes, b"/");
        nuevo.mascara.store(self.mascara.load(Ordering::Relaxed), Ordering::Relaxed);
        nuevo
    }

    /// Tras `pivot_root`: si la raíz o el directorio actual eran la raíz `vieja`
    /// (montaje y ruta), pasan a la nueva.
    fn mudar_raiz(&self, vieja: (u32, &[u8]), nueva: &Lugar) {
        for m in [&self.raiz, &self.actual] {
            let l = al_corriente(m);
            if l.montaje.as_ref().is_some_and(|x| x.id == vieja.0) && l.ruta == vieja.1 {
                let viejo = core::mem::replace(&mut *m.tomar(), nueva.clone());
                drop(viejo);
            }
        }
    }
}

/// Los contextos de rutas de todos los hilos, una vez cada uno.
fn contextos() -> Vec<Arc<ContextoRutas>> {
    let mut v: Vec<Arc<ContextoRutas>> = Vec::new();
    for h in crate::proceso::TABLA.todos().iter().flat_map(|p| p.hilos()) {
        let c = h.rutas();
        if !v.iter().any(|x| Arc::ptr_eq(x, &c)) {
            v.push(c);
        }
    }
    v
}

/// Lleva a la raíz nueva a los procesos que estaban en la vieja. Con el turno de
/// `RENOMBRANDO`.
pub fn mudar_raices(vieja: (u32, &[u8]), nueva: &Lugar) {
    contextos().iter().for_each(|c| c.mudar_raiz(vieja, nueva));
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

/// Veces que se empieza de nuevo porque lo que se movió se sigue moviendo.
const MAX_REPETIDAS: u32 = 8;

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
    /// Había un enlace, o se movió algo de lo que se partía: cambió lo que queda
    /// por recorrer.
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

/// Si algo está montado en `ruta`, que es del montaje de `dir`, visto por
/// cualquiera de los que muestran ese sistema de archivos (no se puede quitar ni
/// renombrar).
pub fn es_montaje(dir: &Lugar, ruta: &[u8]) -> bool {
    let (Some(m), Some(conjunto)) = (&dir.montaje, dir.conjunto()) else { return false };
    let Some(dentro) = m.por_dentro(ruta) else { return false };
    let lista = conjunto.foto().0;
    lista.iter().filter(|x| x.id != x.padre).any(|x| {
        lista.iter().any(|p| p.id == x.padre && p.sistema == m.sistema && p.por_dentro(&x.punto).is_some_and(|r| r == dentro))
    })
}

fn es_real(nodo: &Arc<dyn Nodo>) -> Option<&Real> {
    nodo.como_cualquiera().downcast_ref::<Real>()
}

fn es_nada(nodo: &Arc<dyn Nodo>) -> bool {
    nodo.como_cualquiera().is::<Nada>()
}

/// La raíz de un conjunto de montajes, sin contar ningún `chroot`.
pub fn raiz_de(h: &Hilo, montajes: &Montajes) -> Res<Lugar> {
    let (lista, al_dia) = montajes.foto();
    lugar_de(h, &lista, al_dia, b"/")
}

/// El lugar de una ruta física (sin enlaces), con los montajes de una `foto`.
fn lugar_de(h: &Hilo, lista: &[Arc<Montaje>], al_dia: u64, ruta: &[u8]) -> Res<Lugar> {
    let ruta = if ruta.is_empty() { &b"/"[..] } else { ruta };
    lugar_en(h, montaje_de(lista, ruta).ok_or(Errno::ENOENT)?, al_dia, ruta)
}

/// Lo que hay en una ruta física de ese montaje, sin mirar qué hay montado ahí.
fn lugar_en(h: &Hilo, montaje: &Arc<Montaje>, al_dia: u64, ruta: &[u8]) -> Res<Lugar> {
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
    Ok(Lugar { nodo, montaje: Some(montaje.clone()), ruta: ruta.to_vec(), al_dia })
}

/// El mismo montaje y la misma ruta.
fn mismo_sitio(a: &Lugar, b: &Lugar) -> bool {
    a.ruta == b.ruta && a.montaje.as_ref().map(|m| m.id) == b.montaje.as_ref().map(|m| m.id)
}

/// Un directorio abierto del que se subió por su ruta, y dónde debe estar para
/// que esa ruta valga.
struct Sitio {
    lugar: Lugar,
    manija: Arc<Manija>,
    /// Es la raíz del proceso.
    raiz: bool,
    abierto: u32,
    base: u32,
    ruta: Vec<u8>,
}

struct Paseo<'a> {
    h: &'a Hilo,
    /// La ruta pedida.
    texto: &'a [u8],
    /// Los montajes del espacio donde está `actual`, que puede no ser el de `h`:
    /// lo abierto sigue en el suyo.
    conjunto: Option<Arc<Montajes>>,
    lista: Vec<Arc<Montaje>>,
    /// El último cambio que tiene `lista`.
    numero: u64,
    credenciales: Arc<Credenciales>,
    raiz: Lugar,
    /// Dónde se empieza.
    partida: Lugar,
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
    /// Lo que tiene que comprobar la siguiente pregunta al servicio. Vacío
    /// siempre que `actual` no es del disco.
    por_comprobar: Vec<Sitio>,
    /// `actual` es el directorio que está tantos niveles por encima de esa
    /// apertura, y falta comprobarla.
    subida: Option<(Arc<Manija>, usize)>,
    /// Dónde dijo el servicio que están los que se movieron.
    corregidas: Vec<(Arc<Manija>, Vec<u8>)>,
    /// Veces que hubo que empezar de nuevo.
    repetidas: u32,
}

/// Si una ruta solo puede acabar en un directorio.
fn pide_directorio(ruta: &[u8]) -> bool {
    ruta.last() == Some(&b'/') || ruta == b"." || ruta.ends_with(b"/.")
}

impl<'a> Paseo<'a> {
    fn nuevo(h: &'a Hilo, dirfd: i32, ruta: &'a [u8], o: Opciones) -> Res<Paseo<'a>> {
        if ruta.is_empty() {
            return Err(Errno::ENOENT);
        }
        let absoluta = ruta.first() == Some(&b'/');
        let desde_base = o.resolver & (restringir::DEBAJO | restringir::COMO_RAIZ) != 0;
        if absoluta && o.resolver & restringir::DEBAJO != 0 {
            return Err(Errno::EXDEV);
        }
        let contexto = h.rutas();
        let de_ruta = |l: Lugar| {
            if !es_nada(&l.nodo) {
                return Ok(l);
            }
            let (lista, numero) = contexto.montajes.foto();
            lugar_de(h, &lista, numero, &l.ruta)
        };
        let mut raiz = de_ruta(contexto.raiz())?;
        let actual = if absoluta && !desde_base {
            raiz.clone()
        } else if dirfd == ACTUAL {
            de_ruta(contexto.actual())?
        } else {
            directorio_de(h, dirfd)?
        };
        if o.resolver & restringir::COMO_RAIZ != 0 {
            raiz = actual.clone();
        }
        let mut paseo = Paseo {
            h,
            texto: ruta,
            conjunto: None,
            lista: Vec::new(),
            numero: 0,
            credenciales: h.credenciales(),
            raiz,
            partida: actual.clone(),
            inicio: actual.ruta.clone(),
            actual,
            pendientes: Vec::new(),
            cola: partes(ruta).map(<[u8]>::to_vec).collect(),
            restricciones: o.resolver,
            sin_seguir_ultimo: o.sin_seguir_ultimo,
            exigir_directorio: pide_directorio(ruta),
            directorio_sabido: true,
            enlaces: 0,
            por_comprobar: Vec::new(),
            subida: None,
            corregidas: Vec::new(),
            repetidas: 0,
        };
        paseo.sincronizar();
        paseo.inicio = paseo.actual.ruta.clone();
        Ok(paseo)
    }

    /// Toma los montajes del espacio donde está `actual`, y pone los lugares al
    /// día con ellos: si hay un cambio entre medias, se vuelven a mirar. Lo que ya
    /// se desmontó solo tiene su propio montaje.
    fn sincronizar(&mut self) {
        self.conjunto = self.actual.conjunto();
        loop {
            (self.lista, self.numero) = match &self.conjunto {
                Some(c) => c.foto(),
                None => (Vec::new(), 0),
            };
            self.actual.corregir();
            self.raiz.corregir();
            self.partida.corregir();
            if self.conjunto.as_ref().is_none_or(|c| c.numero() == self.numero) {
                break;
            }
        }
        if let Some(m) = &self.actual.montaje
            && !self.lista.iter().any(|x| x.id == m.id)
        {
            self.lista = alloc::vec![m.clone()];
        }
    }

    /// `actual` pasa a ser un lugar guardado, que puede ser de otro espacio o de
    /// después de la última `foto`.
    fn saltar(&mut self, l: Lugar) {
        let otro = l.montaje.as_ref().map(|m| m.conjunto.as_ptr()) != self.conjunto.as_ref().map(Arc::as_ptr);
        let viejo = l.al_dia != self.numero;
        let falta = l.montaje.as_ref().is_some_and(|m| !self.lista.iter().any(|x| x.id == m.id));
        self.actual = l;
        if otro || viejo || falta {
            self.sincronizar();
        }
    }

    /// Vuelve al punto de partida, con lo que ya se sabe de lo que se movió.
    fn empezar(&mut self) {
        self.actual = self.partida.clone();
        self.sincronizar();
        self.inicio = self.partida.ruta.clone();
        self.pendientes.clear();
        self.cola = partes(self.texto).map(<[u8]>::to_vec).collect();
        self.exigir_directorio = pide_directorio(self.texto);
        self.directorio_sabido = true;
        self.enlaces = 0;
        self.por_comprobar.clear();
        self.subida = None;
    }

    /// Antes de subir por la ruta de `actual`: si es un directorio abierto, su
    /// ruta (y la de la raíz del proceso) tendrá que comprobarse.
    fn situar(&mut self) {
        let Some(manija) = es_real(&self.actual.nodo).and_then(Real::abierto).cloned() else { return };
        if let Some((_, ruta)) = self.corregidas.iter().find(|(m, _)| Arc::ptr_eq(m, &manija)) {
            self.actual.ruta = ruta.clone();
        }
        self.anotar_sitio(self.actual.clone(), false);
        // La de la distribución es la de su ruta: no se mueve.
        if self.raiz.ruta != b"/" {
            self.anotar_sitio(self.raiz.clone(), true);
        }
    }

    fn anotar_sitio(&mut self, lugar: Lugar, raiz: bool) {
        let Some(real) = es_real(&lugar.nodo) else { return };
        let Some(manija) = real.abierto().cloned() else { return };
        // Se sube por su montaje, aunque otro lo tape.
        let Some(m) = &lugar.montaje else { return };
        let m = self.lista.iter().find(|x| x.id == m.id).unwrap_or(m);
        let Ok(esperado) = lugar_en(self.h, m, self.numero, &lugar.ruta) else { return };
        let Some(donde) = es_real(&esperado.nodo) else { return };
        if donde.abierto().is_some_and(|m| Arc::ptr_eq(m, &manija)) {
            return;
        }
        // Sin su número en esta conexión solo queda la ruta.
        let (abierto, []) = real.base(&self.credenciales) else { return };
        let (base, ruta) = donde.base(&self.credenciales);
        let ruta = ruta.to_vec();
        self.por_comprobar.push(Sitio { lugar, manija, raiz, abierto, base, ruta });
    }

    /// Hace ya la comprobación que quede, para seguir fuera del disco o decidir
    /// por la ruta. `false` = algo se movió y se empieza de nuevo.
    fn asegurar_sitio(&mut self) -> Res<bool> {
        if self.por_comprobar.is_empty() {
            return Ok(true);
        }
        let r = self.preguntar(0, b"/", Final::default())?;
        if r.codigo == resolver_s::MOVIDO {
            self.reubicar()?;
            return Ok(false);
        }
        self.por_comprobar.clear();
        self.subida = None;
        Ok(true)
    }

    /// El directorio al que se subió desde una apertura no se alcanza por su ruta
    /// con los permisos de quien pide. Como en Linux, para `..` basta con poder
    /// pasar por el que se deja: se abre desde ella, a la vez que se comprueba.
    fn abrir_subida(&mut self) -> Res<()> {
        let Some((manija, niveles)) = self.subida.take() else { return Err(Errno::EACCES) };
        let base = manija.numero_en(&self.credenciales).ok_or(Errno::EACCES)?;
        let ruta = alloc::vec![&b".."[..]; niveles].join(&b'/');
        let r = self.preguntar(base, &ruta, Final { opciones: resolver_s::ABRIR, permisos: 0 })?;
        if r.codigo == resolver_s::MOVIDO {
            return self.reubicar();
        }
        self.por_comprobar.clear();
        if r.manija == 0 {
            return Err(Errno::ENOTDIR);
        }
        let abierto = Manija::nueva(self.credenciales.archivos.clone(), r.manija);
        let ruta = es_real(&self.actual.nodo).ok_or(Errno::ENOENT)?.ruta().to_vec();
        self.actual.nodo = Real::con(ruta, Some(abierto));
        Ok(())
    }

    /// `RESOLVER`, con lo que haya por comprobar.
    fn preguntar(&self, base: u32, ruta: &[u8], p: Final) -> Res<Resuelto> {
        let sitios: Vec<cliente::Sitio<'_>> =
            self.por_comprobar.iter().map(|s| cliente::Sitio { abierto: s.abierto, base: s.base, ruta: &s.ruta }).collect();
        self.credenciales.archivos.resolver_si(&sitios, base, ruta, p.opciones, p.permisos).map_err(reales::errno)
    }

    /// Algo no está donde se creía: pregunta dónde está y empieza de nuevo.
    fn reubicar(&mut self) -> Res<()> {
        self.repetidas += 1;
        if self.repetidas > MAX_REPETIDAS {
            return Err(Errno::ENOENT);
        }
        let mut cambio = false;
        for s in core::mem::take(&mut self.por_comprobar) {
            let ruta = self.sitio_actual(&s)?;
            cambio |= ruta != s.lugar.ruta;
            if s.raiz {
                self.raiz.ruta = ruta;
            } else {
                self.corregidas.retain(|(m, _)| !Arc::ptr_eq(m, &s.manija));
                self.corregidas.push((s.manija, ruta));
            }
        }
        // Está donde se creía y aun así no se llega por ahí: no se puede pasar.
        if !cambio && self.repetidas > 1 {
            return Err(Errno::EACCES);
        }
        self.empezar();
        Ok(())
    }

    /// La ruta de un directorio abierto en su espacio, ahora. `ENOENT` si
    /// ya no está en su montaje.
    fn sitio_actual(&self, s: &Sitio) -> Res<Vec<u8>> {
        let suyo = s.lugar.montaje.as_ref().ok_or(Errno::ENOENT)?;
        // La raíz del proceso puede ser de otro espacio que el de `actual`.
        let m = self.lista.iter().find(|m| m.id == suyo.id).unwrap_or(suyo);
        let raiz = es_real(&m.raiz).ok_or(Errno::ENOENT)?;
        let (base, ruta) = raiz.base(&self.credenciales);
        let resto = self.credenciales.archivos.ubicar(s.abierto, base, ruta).map_err(reales::errno)?;
        Ok(if resto.is_empty() { m.punto.clone() } else { hijo(&m.punto, &resto) })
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

    /// Va a seguir un enlace que está en el montaje de `actual`.
    fn contar_enlace(&mut self) -> Res<()> {
        self.enlaces += 1;
        if self.actual.montaje.as_ref().is_some_and(|m| m.con_opcion("nosymfollow")) {
            return Err(Errno::ELOOP);
        }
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
            self.saltar(self.raiz.clone());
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
            // saber que es un directorio, o si falta comprobar de dónde se subió.
            let pregunta = pedido.is_some_and(|p| {
                p.opciones != 0 || self.exigir_directorio && !self.directorio_sabido || !self.por_comprobar.is_empty()
            });
            if !pregunta {
                return Ok(Vaciado::Llego(None));
            }
        }
        let juntos = self.pendientes.join(&b'/');
        let (base, ruta) = if juntos.is_empty() {
            let (base, ruta) = real.base(&self.credenciales);
            (base, ruta.to_vec())
        } else {
            real.dentro(&self.credenciales, &juntos)
        };
        let prefijo = partes(&ruta).count().saturating_sub(self.pendientes.len());
        let mut p = pedido.unwrap_or_default();
        // Un enlace solo se abre si no hay que seguirlo; el propio `actual` puede
        // serlo si se llegó por `/proc/<pid>/fd`, y ahí acaba la ruta.
        if p.opciones & resolver_s::PUNTO != 0 && (self.pendientes.is_empty() || !self.seguir_ultimo()) {
            p.opciones |= abrir_s::NO_SEGUIR;
        }
        let r = match self.preguntar(base, &ruta, p) {
            Err(Errno::EACCES) if self.subida.is_some() => {
                self.abrir_subida()?;
                return Ok(Vaciado::Reinicio);
            }
            r => r?,
        };
        if r.codigo == resolver_s::MOVIDO {
            self.reubicar()?;
            return Ok(Vaciado::Reinicio);
        }
        self.por_comprobar.clear();
        self.subida = None;
        match r.codigo {
            resolver_s::ENLACE => {
                // Cuál de los pendientes es el enlace (0 = el propio `actual`,
                // que solo puede serlo si es el final).
                let k = usize::try_from(r.recorridos).ok().and_then(|n| n.checked_sub(prefijo)).unwrap_or(0);
                let n = self.pendientes.len();
                if n == 0 && pedido.is_some() && r.recorridos == prefijo as u64 {
                    if self.exigir_directorio {
                        if r.manija != 0 {
                            let _ = self.credenciales.archivos.cerrar(r.manija);
                        }
                        return Err(Errno::ENOTDIR);
                    }
                    self.llegar(real, &juntos, &r);
                    return Ok(Vaciado::Llego(Some(r)));
                }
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
                        let _ = self.credenciales.archivos.cerrar(r.manija);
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

    /// El montaje y la ruta de lo que contiene a `actual`, sin contar lo que haya
    /// montado ahí; `None` en la raíz del espacio.
    fn donde_arriba(&self) -> Option<(Arc<Montaje>, Vec<u8>)> {
        let mut m = self.actual.montaje.as_ref()?;
        // De la raíz de un montaje se sale por donde está puesto.
        while m.punto == self.actual.ruta {
            let id = self.lista.iter().find(|x| x.id == m.id)?.padre;
            m = self.lista.iter().find(|x| x.id == id && x.id != m.id)?;
        }
        Some((m.clone(), padre(&self.actual.ruta).to_vec()))
    }

    /// El directorio que contiene a `actual`: por la apertura de la que se
    /// bajó, o por su ruta si no se bajó de ninguna o ahí empieza un montaje.
    fn arriba(&self) -> Res<Lugar> {
        let Some((m, ruta)) = self.donde_arriba() else { return Ok(self.actual.clone()) };
        if let Some(tapa) = montado_en(&self.lista, m.id, &ruta) {
            return lugar_en(self.h, tapa, self.numero, &ruta);
        }
        if self.actual.montaje.as_ref().is_some_and(|x| x.id == m.id)
            && let Some(nodo) = es_real(&self.actual.nodo).and_then(Real::subir)
        {
            return Ok(Lugar { nodo, ruta, ..self.actual.clone() });
        }
        lugar_en(self.h, &m, self.numero, &ruta)
    }

    /// Lo que será `subida` al pasar de `actual` a `arriba`.
    fn subida_a(&self, arriba: &Lugar) -> Option<(Arc<Manija>, usize)> {
        // Encima de la raíz de la distribución está ella misma.
        if mismo_sitio(arriba, &self.actual) {
            return self.subida.clone();
        }
        let id = |l: &Lugar| l.montaje.as_ref().map(|m| m.id);
        if id(arriba) != id(&self.actual) {
            return None;
        }
        match es_real(&self.actual.nodo)?.abierto() {
            Some(m) => self.por_comprobar.iter().any(|s| !s.raiz && Arc::ptr_eq(&s.manija, m)).then(|| (m.clone(), 1)),
            None => self.subida.as_ref().map(|(m, niveles)| (m.clone(), niveles + 1)),
        }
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
                self.saltar(lugar);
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
                    // Con `RESOLVE_IN_ROOT` la raíz es el propio directorio.
                    if self.restricciones & restringir::COMO_RAIZ == 0 || !mismo_sitio(&self.actual, &self.raiz) {
                        self.situar();
                    }
                    // La raíz del proceso detiene a quien llega a ella; desde
                    // fuera se sube hasta la de la distribución, que es su
                    // propio directorio de arriba.
                    if !mismo_sitio(&self.actual, &self.raiz) {
                        // Lo que se decide sin preguntarle al servicio se decide
                        // ya comprobado.
                        let en_disco = self.donde_arriba().is_some_and(|(m, ruta)| {
                            es_real(&montado_en(&self.lista, m.id, &ruta).unwrap_or(&m).raiz).is_some()
                        });
                        if (!en_disco || self.restricciones & restringir::SIN_CRUZAR != 0) && !self.asegurar_sitio()? {
                            continue;
                        }
                        // `..` en un archivo no existe.
                        if es_real(&self.actual.nodo).is_none() && !self.actual.nodo.estado(self.h)?.es(modo::DIRECTORIO) {
                            return Err(Errno::ENOTDIR);
                        }
                        let arriba = self.arriba()?;
                        self.comprobar_cruce(arriba.montaje.as_ref())?;
                        self.subida = self.subida_a(&arriba);
                        self.actual = arriba;
                        self.directorio_sabido = true;
                    }
                    continue;
                }
                if c.len() > MAX_NOMBRE {
                    return Err(Errno::ENAMETOOLONG);
                }
                let ruta = hijo(&self.ruta_total(), &c);
                let aqui = self.actual.montaje.as_ref().map(|m| m.id);
                if let Some(m) = aqui.and_then(|id| montado_en(&self.lista, id, &ruta)).cloned() {
                    if self.vaciar_antes_de(c)?.is_none() {
                        continue;
                    }
                    if es_real(&m.raiz).is_none() && !self.asegurar_sitio()? {
                        continue;
                    }
                    self.comprobar_cruce(Some(&m))?;
                    self.actual = Lugar { nodo: m.raiz.clone(), montaje: Some(m), ruta, al_dia: self.numero };
                    self.subida = None;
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
    let lugar = abierto.lugar().ok_or(Errno::ENOTDIR)?;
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
        let mut a = h.rutas().actual();
        if es_nada(&a.nodo) {
            let (lista, numero) = h.rutas().montajes.foto();
            a = lugar_de(h, &lista, numero, &a.ruta)?;
        }
        return Ok(a);
    }
    let abierto = h.descriptores().obtener(fd)?;
    Ok(match abierto.lugar() {
        Some(l) => l,
        None => {
            let ruta = abierto.archivo.nombre().into_bytes();
            Lugar { nodo: Arc::new(DeAbierto(abierto)), montaje: None, ruta, al_dia: 0 }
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
    match landlock::de_archivos(h) {
        // Con `O_PATH` no se restringe nada.
        Some(d) if banderas & o::RUTA == 0 => abrir_restringido(h, &d, dirfd, ruta, banderas, modo_pedido, restricciones),
        _ => abrir_libre(h, dirfd, ruta, banderas, modo_pedido, restricciones),
    }
}

/// Los permisos de lo que se crea.
fn permisos_nuevos(h: &Hilo, modo_pedido: u32) -> u32 {
    modo_pedido & 0o7777 & !h.rutas().mascara.load(Ordering::Relaxed)
}

/// Abrir en un dominio de Landlock: primero se sostiene lo que nombra la ruta,
/// después se comprueba y por último se abre eso mismo.
fn abrir_restringido(
    h: &Hilo,
    d: &Dominio,
    dirfd: i32,
    ruta: &[u8],
    banderas: u32,
    modo_pedido: u32,
    restricciones: u64,
) -> Res<Arc<Abierto>> {
    let permisos = permisos_nuevos(h, modo_pedido);
    if banderas & o::TEMPORAL == o::TEMPORAL {
        if banderas & o::MODO == o::SOLO_LEER || banderas & o::CREAR != 0 {
            return Err(Errno::EINVAL);
        }
        let dir = resolver(h, dirfd, ruta, Opciones { resolver: restricciones, ..Opciones::default() })?;
        let dir = sostener(h, &dir)?;
        landlock::exigir(h, d, &dir, None, landlock::para_abrir(banderas & !o::TRUNCAR, false))?;
        let a = abrir_sin_nombre(h, dir.clone(), banderas, permisos)?;
        landlock::anotar(h, d, &a, &dir, None);
        return Ok(a);
    }
    let crear = banderas & o::CREAR != 0;
    if crear && banderas & o::DIRECTORIO != 0 {
        return Err(Errno::EINVAL);
    }
    let exclusivo = crear && banderas & o::EXCLUSIVO != 0;
    for _ in 0..MAX_REPETIDAS {
        let mut como = o::RUTA | banderas & (o::SIN_SEGUIR | o::DIRECTORIO);
        if exclusivo {
            como |= o::SIN_SEGUIR;
        }
        if crear && pide_directorio(ruta) {
            return Err(Errno::EISDIR);
        }
        let punto = match abrir_libre(h, dirfd, ruta, como, 0, restricciones) {
            Err(Errno::ENOENT) if crear => None,
            r => Some(r?),
        };
        let hecho = match punto {
            Some(_) if exclusivo => return Err(Errno::EEXIST),
            Some(punto) => {
                let estado = punto.archivo.estado(h)?;
                let lugar = punto.lugar().ok_or(Errno::ENOENT)?;
                abrir_comprobado(h, d, sostener(h, &lugar)?, &estado, banderas)?
            }
            None => crear_comprobado(h, d, dirfd, ruta, banderas, permisos, restricciones)?,
        };
        // `None`: cambió mientras se comprobaba.
        if let Some(a) = hecho {
            return Ok(a);
        }
    }
    Err(Errno::ENOENT)
}

/// Abre lo que ya se sostiene en `lugar`, si el dominio lo permite.
fn abrir_comprobado(h: &Hilo, d: &Dominio, mut lugar: Lugar, estado: &Estado, banderas: u32) -> Res<Option<Arc<Abierto>>> {
    let directorio = estado.es(modo::DIRECTORIO);
    if estado.es(modo::ENLACE) {
        return Err(Errno::ELOOP);
    }
    if directorio && (escribe(banderas) || banderas & o::CREAR != 0) {
        return Err(Errno::EISDIR);
    }
    let regular = estado.es(modo::REGULAR);
    if regular && escribe(banderas) {
        solo_lectura(&lugar)?;
    }
    // Truncar solo le hace algo a un archivo.
    let pedidas = if regular { banderas } else { banderas & !o::TRUNCAR };
    landlock::exigir(h, d, &lugar, Some(estado), landlock::para_abrir(pedidas, directorio))?;
    let banderas_nodo = banderas & !(o::CREAR | o::EXCLUSIVO);
    if estado.es(modo::CARACTERES) || estado.es(modo::BLOQUES) {
        con_aparatos(&lugar)?;
    }
    let sostenido = lugar.nodo.clone();
    let archivo = if let Some(real) = es_real(&sostenido) {
        let c = h.credenciales();
        let (base, camino) = real.base(&c);
        let opciones = resolver_s::ABRIR | abrir_s::NO_SEGUIR | reales::opciones_de(banderas_nodo & !o::TRUNCAR);
        let r = c.archivos.resolver(base, camino, opciones, 0).map_err(reales::errno)?;
        let (archivo, nodo) = reales::abrir_resuelto(h, &c.archivos, &r, real, banderas_nodo)?;
        let abierto = reales::estado_desde(&r.atributos, r.volumen);
        if (abierto.aparato, abierto.nodo) != (estado.aparato, estado.nodo) {
            return Ok(None);
        }
        if regular && banderas & o::TRUNCAR != 0 {
            nodo.clone().cambiar(h, &CambioEstado { tamano: Some(0), ..CambioEstado::default() })?;
        }
        lugar.nodo = nodo;
        archivo
    } else {
        abrir_nodo(h, &lugar, banderas_nodo)?
    };
    let (sitio, estado) = (lugar.clone(), *estado);
    let a = terminar_apertura(archivo, banderas, lugar, false);
    landlock::anotar(h, d, &a, &sitio, Some(&estado));
    Ok(Some(a))
}

/// Crea y abre lo que falta al final de `ruta`, si el dominio lo permite.
fn crear_comprobado(
    h: &Hilo,
    d: &Dominio,
    dirfd: i32,
    ruta: &[u8],
    banderas: u32,
    permisos: u32,
    restricciones: u64,
) -> Res<Option<Arc<Abierto>>> {
    let exclusivo = banderas & o::EXCLUSIVO != 0;
    let opciones =
        Opciones { sin_seguir_ultimo: exclusivo || banderas & o::SIN_SEGUIR != 0, vacia: false, resolver: restricciones };
    let Fin::Falta { dir, nombre } = Paseo::nuevo(h, dirfd, ruta, opciones)?.andar(Final::default())? else {
        return Ok(None);
    };
    let dir = sostener(h, &dir)?;
    solo_lectura(&dir)?;
    let pedidos = landlock::en_archivo::CREAR_ARCHIVO | landlock::para_abrir(banderas & !o::TRUNCAR, false);
    landlock::exigir(h, d, &dir, None, pedidos)?;
    let ya_esta = |e: Errno| if e == Errno::EEXIST && !exclusivo { Ok(None) } else { Err(e) };
    let banderas_nodo = banderas & !(o::CREAR | o::EXCLUSIVO | o::TRUNCAR);
    let (archivo, nodo): (Arc<dyn Archivo>, Arc<dyn Nodo>) = if let Some(real) = es_real(&dir.nodo) {
        let c = h.credenciales();
        let (base, camino) = real.dentro(&c, &nombre);
        let opciones =
            resolver_s::ABRIR | abrir_s::CREAR | abrir_s::EXCLUSIVO | abrir_s::NO_SEGUIR | reales::opciones_de(banderas_nodo);
        let r = match c.archivos.resolver(base, &camino, opciones, permisos).map_err(reales::errno) {
            Ok(r) => r,
            Err(e) => return ya_esta(e),
        };
        let nuevo = real.bajar(&nombre, None, None);
        let (archivo, nodo) = reales::abrir_resuelto(h, &c.archivos, &r, &nuevo, banderas_nodo)?;
        if r.codigo != resolver_s::CREADO {
            return ya_esta(Errno::EEXIST);
        }
        (archivo, nodo)
    } else {
        let nodo = match dir.nodo.crear(h, &nombre, modo::REGULAR | permisos, 0) {
            Ok(n) => n,
            Err(e) => return ya_esta(e),
        };
        (nodo.clone().abrir_creado(h, banderas_nodo)?, nodo)
    };
    let lugar = Lugar { nodo, ruta: hijo(&dir.ruta, &nombre), ..dir.clone() };
    let a = terminar_apertura(archivo, banderas, lugar, true);
    landlock::anotar(h, d, &a, &dir, None);
    Ok(Some(a))
}

fn abrir_libre(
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
    let permisos = permisos_nuevos(h, modo_pedido);
    let solo_ruta = banderas & o::RUTA != 0;
    if !solo_ruta && banderas & o::TEMPORAL == o::TEMPORAL {
        if banderas & o::MODO == o::SOLO_LEER || banderas & o::CREAR != 0 {
            return Err(Errno::EINVAL);
        }
        let dir = resolver(h, dirfd, ruta, Opciones { resolver: restricciones, ..Opciones::default() })?;
        return abrir_sin_nombre(h, dir, banderas, permisos);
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
    if solo_ruta {
        pedido.opciones |= resolver_s::PUNTO;
    }
    let paseo = Paseo::nuevo(h, dirfd, ruta, opciones)?;
    if crear && paseo.exigir_directorio {
        return Err(Errno::EISDIR);
    }
    let cliente = paseo.credenciales.archivos.clone();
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
            let lugar = Lugar { nodo: nodo.clone(), ruta: hijo(&dir.ruta, &nombre), ..dir };
            creado = true;
            (nodo.abrir_creado(h, banderas & !(o::CREAR | o::EXCLUSIVO | o::TRUNCAR))?, lugar)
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
            }
            if crear && r.atributos.tipo == TipoNodo::Directorio {
                if r.manija != 0 {
                    let _ = cliente.cerrar(r.manija);
                }
                return Err(Errno::EISDIR);
            }
            if !solo_ruta && matches!(r.atributos.tipo, TipoNodo::AparatoCaracteres | TipoNodo::AparatoBloques) {
                con_aparatos(&lugar)?;
            }
            let encontrado = lugar.nodo.clone();
            let real = es_real(&encontrado).ok_or(Errno::ENOENT)?;
            let (archivo, nodo) = reales::abrir_resuelto(h, &cliente, &r, real, banderas)?;
            lugar.nodo = nodo;
            (archivo, lugar)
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
            (abrir_nodo(h, &lugar, banderas)?, lugar)
        }
    };
    Ok(terminar_apertura(archivo, banderas, lugar, creado))
}

/// Lo avisa y lo deja listo para un descriptor.
fn terminar_apertura(archivo: Arc<dyn Archivo>, banderas: u32, lugar: Lugar, creado: bool) -> Arc<Abierto> {
    let solo_ruta = banderas & o::RUTA != 0;
    if creado {
        avisar_de(&lugar, en::CREADO);
    }
    if !solo_ruta {
        avisar_de(&lugar, en::ABIERTO);
        if banderas & o::TRUNCAR != 0 && !creado {
            avisar_de(&lugar, en::MODIFICADO);
        }
    }
    Abierto::nuevo(archivo, banderas, Some(lugar))
}

/// Abre un nodo ya encontrado.
fn abrir_nodo(h: &Hilo, lugar: &Lugar, banderas: u32) -> Res<Arc<dyn Archivo>> {
    let nodo = &lugar.nodo;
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
    if estado.es(modo::CARACTERES) || estado.es(modo::BLOQUES) {
        con_aparatos(lugar)?;
    }
    nodo.clone().abrir(h, banderas & !(o::CREAR | o::EXCLUSIVO))
}

/// `EACCES` si los aparatos no se abren por ese montaje (`nodev`).
fn con_aparatos(lugar: &Lugar) -> Res<()> {
    let sin = lugar.montaje.as_ref().is_some_and(|m| m.banderas() & montajes::fija::SIN_APARATOS != 0);
    if sin { Err(Errno::EACCES) } else { Ok(()) }
}

/// `EROFS` si el lugar está en un montaje de solo lectura.
fn solo_lectura(lugar: &Lugar) -> Res<()> {
    if lugar.montaje.as_ref().is_some_and(|m| m.solo_lectura) {
        return Err(Errno::EROFS);
    }
    Ok(())
}

/// `O_TMPFILE`: un archivo sin nombre en un directorio.
fn abrir_sin_nombre(h: &Hilo, dir: Lugar, banderas: u32, permisos: u32) -> Res<Arc<Abierto>> {
    solo_lectura(&dir)?;
    let mut lugar = dir.clone();
    lugar.ruta = hijo(&dir.ruta, b"#sin-nombre");
    let archivo: Arc<dyn Archivo> = if let Some(real) = es_real(&dir.nodo) {
        let credenciales = h.credenciales();
        let cliente = credenciales.archivos.clone();
        let (base, r) = real.base(&credenciales);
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
            version: None,
        };
        let (archivo, nodo) = reales::abrir_resuelto(h, &cliente, &r, real, banderas & !o::DIRECTORIO)?;
        lugar.nodo = nodo;
        archivo
    } else {
        let nodo = super::memoria_temporal::sin_nombre(h, &dir.nodo, permisos)?;
        lugar.nodo = nodo.clone();
        nodo.abrir_creado(h, banderas & o::MODO)?
    };
    Ok(Abierto::nuevo(archivo, banderas & !o::DIRECTORIO, Some(lugar)))
}

/// Los cambios de nombre de directorios se hacen y se anotan de uno en uno: el
/// orden en que se anotan es el que tuvieron en el disco.
pub static RENOMBRANDO: Mutex<()> = Mutex::new(());

/// Hace un cambio de nombre (`hacer`) en el que `uno`, `otro` (al intercambiar) o
/// los dos son directorios (directorio, nombre y si lo es), y lo anota en
/// todos los espacios de montajes que lo muestren. Lo que ya se tenía debajo se
/// corrige al usarse (`Lugar::corregir`).
pub fn renombrar_directorio(
    uno: (&Lugar, &[u8], bool),
    otro: (&Lugar, &[u8], bool),
    hacer: impl FnOnce() -> Res<()>,
) -> Res<()> {
    let turno = RENOMBRANDO.tomar();
    let por_dentro = |(dir, nombre, _): (&Lugar, &[u8], bool)| {
        let mut dir = dir.clone();
        dir.corregir();
        let m = dir.montaje?;
        Some((m.sistema, hijo(&m.por_dentro(&dir.ruta)?, nombre)))
    };
    let (de, a) = (por_dentro(uno), por_dentro(otro));
    hacer()?;
    if let (Some((sistema, de)), Some((_, a))) = (de, a)
        && de != a
    {
        let mut pares: Vec<Par> = Vec::new();
        if otro.2 {
            pares.push((a.clone(), de.clone()));
        }
        if uno.2 {
            pares.push((de, a));
        }
        for m in montajes::todos() {
            m.renombrado(sistema, &pares);
        }
    }
    drop(turno);
    recortar_cambios();
    Ok(())
}

/// Si se juntaron muchos cambios, corrige ya los directorios actuales, las raíces
/// y lo abierto de todos los procesos, y olvida los viejos.
pub fn recortar_cambios() {
    let llenos: Vec<(Arc<Montajes>, u64)> =
        montajes::todos().into_iter().filter(|m| m.por_recortar()).map(|m| (m.clone(), m.numero())).collect();
    if llenos.is_empty() {
        return;
    }
    for contexto in contextos() {
        contexto.raiz();
        contexto.actual();
    }
    // Se guardan, y no solo su dirección, para que otra no la reutilice.
    let mut tablas: Vec<Arc<Tabla>> = Vec::new();
    for hilo in crate::proceso::TABLA.todos().iter().flat_map(|p| p.hilos()) {
        let tabla = hilo.descriptores();
        if !tablas.iter().any(|t| Arc::ptr_eq(t, &tabla)) {
            for (_, d) in tabla.todos() {
                d.abierto.lugar();
            }
            tablas.push(tabla);
        }
    }
    for (montajes, numero) in llenos {
        montajes.recortar(numero);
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
