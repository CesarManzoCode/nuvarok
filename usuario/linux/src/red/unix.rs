//! `AF_UNIX`: flujos, datagramas y paquetes en orden, con nombre en el árbol,
//! abstracto o sin nombre; descriptores y credenciales; y el extremo que usa
//! la propia personalidad (la pantalla).
//!
//! Cada extremo es un `Buzon`: guarda lo que le llegó y a quién está unido.
//! Nunca se toman los candados de dos a la vez. Los ciclos entre dos unidos
//! se rompen al cerrar; los de descriptores en vuelo, con `recolectar`.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use biblioteca::sinc::Mutex;

use crate::archivo::{Abierto, Estado, modo};
use crate::archivos::rutas::{ACTUAL, Lugar, Opciones as OpcionesRuta};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, ev};
use crate::hilo::Hilo;
use crate::mundo::Mundo;
use crate::procesos::espacios;
use crate::procesos::landlock;
use crate::usuario::{Destino, Origen};

use super::mensajes::{Control, Credencial, Envio, Recibido};
use super::{Comun, Fila, FilaUnix, Listable, Protocolo, Socket, anotar, bloquear, msg, so, sol, tipo};

/// Datagramas en cola como mucho (`max_dgram_qlen`).
const MAX_DATAGRAMAS: usize = 512;
/// Lo que se copia de una vez.
const TROZO: usize = 64 * 1024;
/// Lo que lleva como mucho cada mensaje de un flujo.
const TROZO_ENVIO: usize = 32 * 1024;
/// Descriptores en vuelo en toda la sesión como mucho.
const MAX_EN_VUELO: usize = 16 * 1024;
/// El dueño de los sockets abstractos que comparten todas las distribuciones.
const COMUN_A_TODOS: &[u8] = b"nuvarok";

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Clave {
    /// `(aparato, nodo)` del archivo socket.
    Nodo(u64, u64),
    /// Distribución (0 = todas) y nombre.
    Abstracto(usize, Vec<u8>),
    /// Distribución y ruta de un socket de la personalidad.
    Interno(usize, Vec<u8>),
}

static NOMBRES: Mutex<BTreeMap<Clave, Weak<Buzon>>> = Mutex::new(BTreeMap::new());

#[derive(Clone, Default)]
struct DelOtro {
    cred: Credencial,
    grupos: Vec<u32>,
}

// --- Descriptores en vuelo -------------------------------------------------

/// Los sockets locales que viajan en algún mensaje, con cuántas veces.
static EN_VUELO: Mutex<BTreeMap<usize, (Weak<Abierto>, usize)>> = Mutex::new(BTreeMap::new());
static TOTAL_EN_VUELO: Mutex<usize> = Mutex::new(0);
static RECOLECTANDO: AtomicBool = AtomicBool::new(false);

fn buzon_de(a: &Abierto) -> Option<Arc<Buzon>> {
    let s = a.archivo.como_cualquiera().downcast_ref::<Socket>()?;
    let p: &dyn core::any::Any = s.p.as_ref();
    p.downcast_ref::<SocketUnix>().map(|u| u.b.clone())
}

fn clave_de(a: &Arc<Abierto>) -> usize {
    Arc::as_ptr(a) as *const u8 as usize
}

/// Los descriptores de un mensaje, contados mientras viajan.
#[derive(Default)]
struct Adjuntos(Vec<Arc<Abierto>>);

impl Adjuntos {
    fn nuevos(lista: Vec<Arc<Abierto>>) -> Res<Adjuntos> {
        if lista.is_empty() {
            return Ok(Adjuntos(lista));
        }
        {
            let mut total = TOTAL_EN_VUELO.tomar();
            if *total + lista.len() > MAX_EN_VUELO {
                return Err(Errno::ETOOMANYREFS);
            }
            *total += lista.len();
        }
        for a in lista.iter().filter(|a| buzon_de(a).is_some()) {
            let mut v = EN_VUELO.tomar();
            v.entry(clave_de(a)).or_insert_with(|| (Arc::downgrade(a), 0)).1 += 1;
        }
        Ok(Adjuntos(lista))
    }

    fn descontar(lista: &[Arc<Abierto>]) {
        if lista.is_empty() {
            return;
        }
        {
            let mut total = TOTAL_EN_VUELO.tomar();
            *total = total.saturating_sub(lista.len());
        }
        let mut v = EN_VUELO.tomar();
        for a in lista {
            let k = clave_de(a);
            if let Some(e) = v.get_mut(&k) {
                e.1 -= 1;
                if e.1 == 0 {
                    v.remove(&k);
                }
            }
        }
    }

    /// Salen del mensaje hacia quien los recibe.
    fn sacar(&mut self) -> Vec<Arc<Abierto>> {
        let v = core::mem::take(&mut self.0);
        Adjuntos::descontar(&v);
        v
    }
}

impl Drop for Adjuntos {
    fn drop(&mut self) {
        Adjuntos::descontar(&self.0);
    }
}

/// Rompe los ciclos: sockets que ya solo se nombran desde las colas de otros
/// en la misma situación, así que nadie los puede recibir.
fn recolectar() {
    if EN_VUELO.tomar().is_empty() || RECOLECTANDO.swap(true, Ordering::Acquire) {
        return;
    }
    let candidatos: Vec<(usize, Arc<Abierto>, usize)> = EN_VUELO
        .tomar()
        .iter()
        .filter(|(_, (w, n))| w.strong_count() == *n)
        .filter_map(|(k, (w, n))| w.upgrade().map(|a| (*k, a, *n)))
        .collect();
    let indice: BTreeMap<usize, usize> = candidatos.iter().enumerate().map(|(i, c)| (c.0, i)).collect();
    let buzones: Vec<Option<Arc<Buzon>>> = candidatos.iter().map(|c| buzon_de(&c.1)).collect();
    // A qué candidatos nombra la cola de cada candidato.
    let nombra: Vec<Vec<usize>> = buzones
        .iter()
        .map(|b| match b {
            Some(b) => b.en_cola().iter().filter_map(|k| indice.get(k).copied()).collect(),
            None => Vec::new(),
        })
        .collect();
    let mut desde_candidatos = alloc::vec![0usize; candidatos.len()];
    for lista in &nombra {
        for &j in lista {
            desde_candidatos[j] += 1;
        }
    }
    // Vivo: lo nombra algo de fuera, o algo vivo.
    let mut vivo: Vec<bool> = desde_candidatos.iter().zip(&candidatos).map(|(d, c)| *d < c.2).collect();
    let mut pila: Vec<usize> = (0..vivo.len()).filter(|i| vivo[*i]).collect();
    while let Some(i) = pila.pop() {
        for &j in &nombra[i] {
            if !vivo[j] {
                vivo[j] = true;
                pila.push(j);
            }
        }
    }
    let mut basura = Vec::new();
    for (i, b) in buzones.iter().enumerate() {
        if !vivo[i]
            && let Some(b) = b
        {
            basura.push(b.vaciar());
        }
    }
    drop(basura);
    drop(candidatos);
    RECOLECTANDO.store(false, Ordering::Release);
}

// --- El extremo ----------------------------------------------------------------

struct Paquete {
    datos: Vec<u8>,
    desde: usize,
    adjuntos: Adjuntos,
    cred: Credencial,
    /// La `sockaddr` de quien lo mandó.
    origen: Vec<u8>,
}

#[derive(Default)]
struct Dentro {
    cola: VecDeque<Paquete>,
    bytes: usize,
    par: Option<Arc<Buzon>>,
    /// Estuvo unido a alguien.
    unido: bool,
    /// Escuchando: las que esperan y cuántas caben.
    pendientes: VecDeque<Arc<Buzon>>,
    escucha: Option<usize>,
    /// La `sockaddr` a la que se ligó y con qué clave se anotó.
    nombre: Vec<u8>,
    clave: Option<Clave>,
    nombre_par: Vec<u8>,
    sin_leer: bool,
    sin_escribir: bool,
    /// El otro no mandará más.
    par_callado: bool,
    par_cerrado: bool,
    cerrado: bool,
    /// Credenciales de este extremo y del otro.
    yo: DelOtro,
    otro: Option<DelOtro>,
}

struct Buzon {
    comun: Arc<Comun>,
    d: Mutex<Dentro>,
}

impl Listable for Buzon {
    fn comun(&self) -> &Arc<Comun> {
        &self.comun
    }

    fn fila(&self) -> Option<Fila> {
        let (mut f, par, pendientes) = {
            let d = self.d.tomar();
            if d.cerrado {
                return None;
            }
            let (envio, recepcion) = {
                let o = self.comun.op.tomar();
                (o.envio, o.recepcion)
            };
            let f = FilaUnix {
                tipo: self.comun.tipo,
                escuchando: d.escucha.is_some(),
                conectado: d.par.is_some(),
                ruta: d.nombre.get(2..).unwrap_or(&[]).to_vec(),
                inodo: self.comun.inodo,
                uid: self.comun.uid,
                par: d.par.as_ref().map_or(0, |p| p.comun.inodo),
                rx: if d.escucha.is_some() { d.pendientes.len() } else { d.bytes },
                tx: d.escucha.unwrap_or(0),
                esperan: Vec::new(),
                apagado: u8::from(d.sin_leer || d.par_callado) | u8::from(d.sin_escribir) << 1,
                envio,
                recepcion,
            };
            (f, d.par.clone(), d.pendientes.iter().cloned().collect::<Vec<_>>())
        };
        // Los otros buzones se miran ya sin el candado propio.
        if let Some(p) = par
            && !f.escuchando
        {
            f.tx = p.d.tomar().bytes;
        }
        for p in pendientes {
            let quien = p.d.tomar().par.as_ref().map(|q| q.comun.inodo);
            f.esperan.extend(quien);
        }
        Some(Fila::Unix(f))
    }
}

/// La `sockaddr` de un socket sin nombre.
fn sin_nombre() -> Vec<u8> {
    1u16.to_le_bytes().to_vec()
}

fn nuevo_buzon(comun: Arc<Comun>, yo: DelOtro) -> Arc<Buzon> {
    let b = Arc::new(Buzon { comun, d: Mutex::new(Dentro { nombre: sin_nombre(), nombre_par: sin_nombre(), yo, ..Dentro::default() }) });
    let d: Weak<Buzon> = Arc::downgrade(&b);
    anotar(d);
    b
}

/// Las credenciales efectivas de `h` (`SO_PEERCRED`).
fn efectivas(h: &Hilo) -> DelOtro {
    let c = h.credenciales();
    DelOtro { cred: Credencial { pid: h.proceso.pid, uid: c.euid, gid: c.egid }, grupos: c.grupos.clone() }
}

/// Las reales (`SCM_CREDENTIALS`).
fn reales(h: &Hilo) -> Credencial {
    let c = h.credenciales();
    Credencial { pid: h.proceso.pid, uid: c.uid, gid: c.gid }
}

impl Buzon {
    /// Claves de los descriptores que hay en la cola y en las de los pendientes.
    fn en_cola(&self) -> Vec<usize> {
        let (mut salida, pendientes): (Vec<usize>, Vec<Arc<Buzon>>) = {
            let d = self.d.tomar();
            (d.cola.iter().flat_map(|p| p.adjuntos.0.iter().map(clave_de)).collect(), d.pendientes.iter().cloned().collect())
        };
        for p in pendientes {
            let d = p.d.tomar();
            salida.extend(d.cola.iter().flat_map(|p| p.adjuntos.0.iter().map(clave_de)));
        }
        salida
    }

    /// Saca todo lo encolado, para soltarlo fuera del candado.
    fn vaciar(&self) -> (VecDeque<Paquete>, VecDeque<Arc<Buzon>>) {
        let mut d = self.d.tomar();
        d.bytes = 0;
        (core::mem::take(&mut d.cola), core::mem::take(&mut d.pendientes))
    }

    fn cerrar(&self) {
        let (par, clave, pendientes, cola) = {
            let mut d = self.d.tomar();
            if d.cerrado {
                return;
            }
            d.cerrado = true;
            d.escucha = None;
            d.bytes = 0;
            (d.par.take(), d.clave.take(), core::mem::take(&mut d.pendientes), core::mem::take(&mut d.cola))
        };
        if let Some(clave) = clave {
            let mut n = NOMBRES.tomar();
            if n.get(&clave).is_some_and(|w| core::ptr::eq(w.as_ptr(), self)) {
                n.remove(&clave);
            }
        }
        // Las que no se llegaron a aceptar se cierran.
        for p in pendientes {
            p.cerrar();
        }
        if let Some(par) = par {
            let conectado = self.comun.tipo != tipo::DATAGRAMA;
            let mia = {
                let mut d = par.d.tomar();
                let mia = d.par.as_ref().is_some_and(|p| core::ptr::eq(Arc::as_ptr(p), self));
                if mia {
                    d.par_cerrado = true;
                    d.par_callado = true;
                }
                mia
            };
            if mia && conectado {
                // Cerrar sin haber leído todo es un reinicio para el otro.
                if !cola.is_empty() {
                    par.comun.poner_error(Errno::ECONNRESET);
                }
                par.comun.cola.despertar(ev::LECTURA | ev::ESCRITURA | ev::COLGADO | ev::PAR_COLGADO);
            }
        }
        // Quien esperaba lugar en esta cola tiene que enterarse.
        self.comun.cola.despertar(ev::LECTURA | ev::ESCRITURA | ev::COLGADO);
        drop(cola);
        recolectar();
    }

    /// Cabe un mensaje de `n` bytes.
    fn cabe(d: &Dentro, datagramas: bool, n: usize, limite: usize) -> bool {
        d.cola.is_empty() || (d.bytes + n <= limite && !(datagramas && d.cola.len() >= MAX_DATAGRAMAS))
    }

    /// El próximo envío no cabría: lo mismo que decide `entregar`, para que
    /// `poll` no diga que se puede escribir cuando no.
    fn lleno(&self, limite: usize) -> bool {
        let datagramas = self.comun.tipo == tipo::DATAGRAMA;
        let n = if datagramas { 1 } else { TROZO_ENVIO.min(limite) };
        let d = self.d.tomar();
        !d.cerrado && !Buzon::cabe(&d, datagramas, n, limite)
    }

    /// Deja un mensaje en `destino`. `None` = no cabe todavía.
    fn entregar(destino: &Buzon, paquete: &mut Option<Paquete>, limite: usize, desde: Option<&Buzon>) -> Option<Res<()>> {
        let datagramas = destino.comun.tipo == tipo::DATAGRAMA;
        {
            let mut d = destino.d.tomar();
            if d.cerrado {
                return Some(Err(if datagramas { Errno::ECONNREFUSED } else { Errno::EPIPE }));
            }
            if d.sin_leer {
                return Some(Err(Errno::EPIPE));
            }
            // Un socket de datagramas unido a otro solo oye a ese.
            if datagramas
                && let Some(desde) = desde
                && d.par.as_ref().is_some_and(|p| !core::ptr::eq(Arc::as_ptr(p), desde))
            {
                return Some(Err(Errno::EPERM));
            }
            let n = paquete.as_ref().map_or(0, |p| p.datos.len());
            if !Buzon::cabe(&d, datagramas, n, limite) {
                return None;
            }
            if let Some(p) = paquete.take() {
                d.bytes += p.datos.len();
                d.cola.push_back(p);
            }
        }
        destino.comun.cola.despertar(ev::LECTURA);
        Some(Ok(()))
    }

    /// Saca lo que toca recibir: los datos, los descriptores, las credenciales y el origen.
    #[allow(clippy::type_complexity)]
    fn tomar(&self, max: usize, mirar: bool, con_cred: bool) -> Option<Res<(Vec<u8>, usize, Vec<Arc<Abierto>>, Credencial, Vec<u8>)>> {
        if let Some(e) = self.comun.tomar_error() {
            return Some(Err(e));
        }
        let flujo = self.comun.tipo == tipo::FLUJO;
        let mut d = self.d.tomar();
        if d.cola.is_empty() {
            if self.comun.tipo != tipo::DATAGRAMA && !d.unido {
                return Some(Err(if flujo { Errno::EINVAL } else { Errno::ENOTCONN }));
            }
            return (d.sin_leer || (self.comun.tipo != tipo::DATAGRAMA && d.par_callado))
                .then(|| Ok((Vec::new(), 0, Vec::new(), Credencial::default(), Vec::new())));
        }
        if !flujo {
            // Un mensaje entero; lo que no cabe se pierde.
            if mirar {
                let p = d.cola.front()?;
                let v = p.datos[..p.datos.len().min(max)].to_vec();
                return Some(Ok((v, p.datos.len(), p.adjuntos.0.clone(), p.cred, p.origen.clone())));
            }
            let mut p = d.cola.pop_front()?;
            d.bytes = d.bytes.saturating_sub(p.datos.len());
            drop(d);
            let largo = p.datos.len();
            p.datos.truncate(max);
            return Some(Ok((p.datos, largo, p.adjuntos.sacar(), p.cred, p.origen)));
        }
        let mut salida = Vec::new();
        let mut descriptores = Vec::new();
        let mut cred = Credencial::default();
        let mut origen = Vec::new();
        let mut k = 0;
        while let Some(p) = d.cola.get_mut(k) {
            let primero = salida.is_empty();
            // No se juntan datos de quien manda distinto ni se pasa de otros descriptores.
            if !primero && (!p.adjuntos.0.is_empty() || (con_cred && p.cred != cred) || salida.len() >= max) {
                break;
            }
            if primero {
                cred = p.cred;
                origen = p.origen.clone();
            }
            let n = (max - salida.len()).min(p.datos.len() - p.desde);
            salida.extend_from_slice(&p.datos[p.desde..p.desde + n]);
            let traia = !p.adjuntos.0.is_empty();
            if traia {
                descriptores = if mirar { p.adjuntos.0.clone() } else { p.adjuntos.sacar() };
            }
            if mirar {
                k += 1;
            } else {
                p.desde += n;
                let agotado = p.desde == p.datos.len();
                d.bytes = d.bytes.saturating_sub(n);
                if agotado {
                    d.cola.pop_front();
                }
            }
            if traia || salida.len() >= max {
                break;
            }
        }
        let largo = salida.len();
        Some(Ok((salida, largo, descriptores, cred, origen)))
    }

    /// Avisa que se hizo lugar en esta cola.
    fn hubo_lugar(&self) {
        let par = self.d.tomar().par.clone();
        self.comun.cola.despertar(ev::ESCRITURA);
        if let Some(p) = par {
            p.comun.cola.despertar(ev::ESCRITURA);
        }
    }
}

// --- Nombres ----------------------------------------------------------------------

enum Nombre<'a> {
    Ruta(&'a [u8]),
    Abstracto(&'a [u8]),
    Ninguno,
}

fn leer_nombre(dir: &[u8]) -> Res<Nombre<'_>> {
    if dir.len() < 2 || dir.len() > 110 || u16::from_le_bytes([dir[0], dir[1]]) != 1 {
        return Err(Errno::EINVAL);
    }
    Ok(match &dir[2..] {
        [] => Nombre::Ninguno,
        [0, resto @ ..] => Nombre::Abstracto(resto),
        r => {
            let ruta = r.split(|b| *b == 0).next().unwrap_or(&[]);
            Nombre::Ruta(ruta)
        }
    })
}

fn con_nombre(bytes: &[u8]) -> Vec<u8> {
    let mut v = sin_nombre();
    v.extend_from_slice(bytes);
    v
}

fn distribucion(m: &Mundo) -> usize {
    core::ptr::from_ref(m) as usize
}

fn clave_abstracta(m: &Mundo, nombre: &[u8]) -> Clave {
    let de = if nombre.starts_with(COMUN_A_TODOS) { 0 } else { distribucion(m) };
    Clave::Abstracto(de, nombre.to_vec())
}

/// Como la ve `h`: un espacio de red aparte tiene los suyos.
fn clave_abstracta_de(h: &Hilo, nombre: &[u8]) -> Clave {
    match espacios::red(h) {
        Some(r) => Clave::Abstracto(r.numero as usize, nombre.to_vec()),
        None => clave_abstracta(&h.proceso.mundo, nombre),
    }
}

fn buscar(clave: &Clave) -> Option<Arc<Buzon>> {
    NOMBRES.tomar().get(clave).and_then(Weak::upgrade)
}

/// `false` si el nombre ya lo tiene un socket vivo.
fn registrar(clave: Clave, b: &Arc<Buzon>) -> bool {
    let mut n = NOMBRES.tomar();
    if n.get(&clave).is_some_and(|w| w.strong_count() != 0) {
        return false;
    }
    n.insert(clave, Arc::downgrade(b));
    true
}

/// El socket de la personalidad que `h` ve en `ruta`. Se conocen por su lugar,
/// lo muestre el montaje que lo muestre, y tengan nodo o no.
fn interno_en(h: &Hilo, ruta: &[u8]) -> Option<Arc<Buzon>> {
    use crate::archivos::montajes::montaje_de;
    use crate::archivos::rutas::{hijo, resolver, resolver_padre};
    let mundo = &h.proceso.mundo;
    let de = distribucion(mundo);
    let lugar = resolver(h, ACTUAL, ruta, OpcionesRuta::default()).ok().map(|l| (l.montaje, l.ruta)).or_else(|| {
        let (padre, nombre) = resolver_padre(h, ACTUAL, ruta).ok()?;
        Some((padre.montaje, hijo(&padre.ruta, &nombre)))
    });
    let Some((montaje, entera)) = lugar else {
        // Falta su carpeta. Con la raíz o los montajes cambiados, no existe.
        let r = h.rutas();
        let sin_cambiar = r.montajes.espacio == 0 && r.raiz().ruta == b"/";
        return sin_cambiar.then(|| buscar(&Clave::Interno(de, ruta.to_vec())))?;
    };
    let clave = montaje?.clave(&entera)?;
    let suyas: Vec<Vec<u8>> =
        INTERNAS.tomar().iter().filter(|x| x.1 == de && x.0.strong_count() != 0).map(|x| x.2.clone()).collect();
    if suyas.is_empty() {
        return None;
    }
    let lista = mundo.montajes.foto().0;
    let es = |r: &Vec<u8>| montaje_de(&lista, r).and_then(|m| m.clave(r)).is_some_and(|c| c == clave);
    buscar(&Clave::Interno(de, suyas.into_iter().find(es)?))
}

/// El socket que hay en `ruta`.
fn en_ruta(h: &Hilo, ruta: &[u8]) -> Res<Arc<Buzon>> {
    if let Some(b) = interno_en(h, ruta) {
        if landlock::de_archivos(h).is_some() {
            let (padre, nombre) = crate::archivos::rutas::resolver_padre(h, ACTUAL, ruta)?;
            let estado = padre.nodo.buscar(h, &nombre).and_then(|n| n.estado(h)).ok();
            let lugar = Lugar { ruta: crate::archivos::rutas::hijo(&padre.ruta, &nombre), ..padre };
            permitido(h, &lugar, estado.as_ref(), &b)?;
        }
        return Ok(b);
    }
    let mut lugar = crate::archivos::rutas::resolver(h, ACTUAL, ruta, OpcionesRuta::default())?;
    if landlock::de_archivos(h).is_some() {
        lugar = crate::archivos::rutas::sostener(h, &lugar)?;
    }
    let e = lugar.nodo.estado(h)?;
    if !e.es(modo::SOCKET) {
        return Err(Errno::ECONNREFUSED);
    }
    // Hace falta permiso de escritura en el socket.
    let c = h.credenciales();
    let bit = if c.fsuid == e.dueno {
        0o200
    } else if c.es_del_grupo(e.grupo) {
        0o020
    } else {
        0o002
    };
    if e.modo & bit == 0 && !c.puede_con(1, e.dueno, e.grupo) {
        return Err(Errno::EACCES);
    }
    let b = buscar(&Clave::Nodo(e.aparato, e.nodo)).ok_or(Errno::ECONNREFUSED)?;
    permitido(h, &lugar, Some(&e), &b)?;
    Ok(b)
}

/// Landlock deja que `h` le hable a `b`, que está en `lugar`.
fn permitido(h: &Hilo, lugar: &Lugar, estado: Option<&Estado>, b: &Buzon) -> Res<()> {
    let suyo = b.comun.dominio_creador.tomar().clone();
    landlock::al_enchufe_en(h, lugar, estado, suyo.as_deref())
}

/// El socket con ese nombre, del mismo tipo que quien lo busca. A `ya`, con el
/// que está unido, siempre se le puede hablar.
fn destino(h: &Hilo, dir: &[u8], quiere: i32, ya: Option<&Arc<Buzon>>) -> Res<Arc<Buzon>> {
    let b = match leer_nombre(dir)? {
        Nombre::Ruta(r) => en_ruta(h, r)?,
        Nombre::Abstracto(a) => {
            let b = buscar(&clave_abstracta_de(h, a)).ok_or(Errno::ECONNREFUSED)?;
            if !ya.is_some_and(|y| Arc::ptr_eq(y, &b)) {
                let suyo = b.comun.dominio_creador.tomar().clone();
                landlock::al_enchufe_abstracto(h, suyo.as_deref())?;
            }
            b
        }
        Nombre::Ninguno => return Err(Errno::EINVAL),
    };
    if b.comun.tipo != quiere {
        return Err(Errno::EPROTOTYPE);
    }
    Ok(b)
}

/// Un nombre abstracto libre, como los que pone Linux solo.
fn ligar_solo(h: &Hilo, b: &Arc<Buzon>) -> Res<()> {
    static SIGUIENTE: AtomicU32 = AtomicU32::new(1);
    for _ in 0..0x10_0000 {
        let n = SIGUIENTE.fetch_add(1, Ordering::Relaxed) & 0xf_ffff;
        let texto = alloc::format!("{:05x}", n);
        let clave = clave_abstracta_de(h, texto.as_bytes());
        if registrar(clave.clone(), b) {
            let mut d = b.d.tomar();
            let mut nombre = alloc::vec![0u8];
            nombre.extend_from_slice(texto.as_bytes());
            d.nombre = con_nombre(&nombre);
            d.clave = Some(clave);
            return Ok(());
        }
    }
    Err(Errno::ENOSPC)
}

// --- El socket de un programa -------------------------------------------------

pub(crate) struct SocketUnix {
    b: Arc<Buzon>,
}

impl SocketUnix {
    pub fn nuevo(h: &Hilo, comun: Arc<Comun>) -> SocketUnix {
        *comun.dominio_creador.tomar() = landlock::de(h);
        SocketUnix { b: nuevo_buzon(comun, efectivas(h)) }
    }
}

/// `socketpair`.
pub(crate) fn par(h: &Hilo, uno: Arc<Comun>, dos: Arc<Comun>) -> (SocketUnix, SocketUnix) {
    for c in [&uno, &dos] {
        *c.dominio_creador.tomar() = landlock::de(h);
    }
    let yo = efectivas(h);
    let (a, b) = (nuevo_buzon(uno, yo.clone()), nuevo_buzon(dos, yo.clone()));
    for (x, y) in [(&a, &b), (&b, &a)] {
        let mut d = x.d.tomar();
        d.par = Some(y.clone());
        d.unido = true;
        d.otro = Some(yo.clone());
    }
    (SocketUnix { b: a }, SocketUnix { b })
}

impl Drop for SocketUnix {
    fn drop(&mut self) {
        self.b.cerrar();
    }
}

/// Une un extremo nuevo (el del servidor) a `cliente` y lo deja esperando en `oyente`.
fn unir(oyente: &Arc<Buzon>, cliente: &Arc<Buzon>) -> Option<Res<()>> {
    let (nombre, yo) = {
        let d = oyente.d.tomar();
        let Some(maximo) = d.escucha else { return Some(Err(Errno::ECONNREFUSED)) };
        if d.pendientes.len() > maximo {
            return None;
        }
        (d.nombre.clone(), d.yo.clone())
    };
    let c = &oyente.comun;
    let comun = Comun::nuevo(c.dominio, c.tipo, c.protocolo, c.uid, c.gid);
    *comun.red.tomar() = c.red();
    let suyo = nuevo_buzon(comun, yo.clone());
    if c.op.tomar().pasar_cred {
        suyo.comun.op.tomar().pasar_cred = true;
    }
    let (mi_nombre, mi) = {
        let d = cliente.d.tomar();
        (d.nombre.clone(), d.yo.clone())
    };
    {
        let mut d = suyo.d.tomar();
        d.par = Some(cliente.clone());
        d.unido = true;
        d.nombre = nombre.clone();
        d.nombre_par = mi_nombre;
        d.otro = Some(mi);
    }
    // El cliente queda unido antes de que lo puedan aceptar.
    {
        let mut d = cliente.d.tomar();
        d.par = Some(suyo.clone());
        d.unido = true;
        d.nombre_par = nombre;
        d.otro = Some(yo);
    }
    {
        let mut d = oyente.d.tomar();
        if d.escucha.is_none() {
            drop(d);
            {
                let mut d = cliente.d.tomar();
                d.par = None;
                d.unido = false;
            }
            suyo.d.tomar().par = None;
            return Some(Err(Errno::ECONNREFUSED));
        }
        d.pendientes.push_back(suyo);
    }
    oyente.comun.cola.despertar(ev::LECTURA);
    Some(Ok(()))
}

impl Protocolo for SocketUnix {
    fn comun(&self) -> &Arc<Comun> {
        &self.b.comun
    }

    fn ligar(&self, h: &Hilo, dir: &[u8]) -> Res<()> {
        if self.b.d.tomar().clave.is_some() {
            return Err(Errno::EINVAL);
        }
        match leer_nombre(dir)? {
            Nombre::Ninguno => ligar_solo(h, &self.b),
            Nombre::Abstracto(a) => {
                let clave = clave_abstracta_de(h, a);
                if !registrar(clave.clone(), &self.b) {
                    return Err(Errno::EADDRINUSE);
                }
                let mut d = self.b.d.tomar();
                d.nombre = dir.to_vec();
                d.clave = Some(clave);
                Ok(())
            }
            Nombre::Ruta(r) => {
                if r.is_empty() {
                    return Err(Errno::ENOENT);
                }
                let (mut padre, nombre) = crate::archivos::rutas::resolver_padre(h, ACTUAL, r)?;
                if landlock::de_archivos(h).is_some() {
                    padre = crate::archivos::rutas::sostener(h, &padre)?;
                    landlock::al_crear(h, &padre, &nombre, modo::SOCKET)
                        .map_err(|e| if e == Errno::EEXIST { Errno::EADDRINUSE } else { e })?;
                }
                let permisos = 0o777 & !h.rutas().mascara.load(Ordering::Relaxed);
                let nodo = padre.nodo.crear(h, &nombre, modo::SOCKET | permisos, 0).map_err(|e| {
                    if e == Errno::EEXIST { Errno::EADDRINUSE } else { e }
                })?;
                let e = nodo.estado(h)?;
                let clave = Clave::Nodo(e.aparato, e.nodo);
                // Un número de nodo reusado deja atrás al que lo tenía.
                NOMBRES.tomar().insert(clave.clone(), Arc::downgrade(&self.b));
                let mut d = self.b.d.tomar();
                d.nombre = con_nombre(r);
                if dir.len() > 2 + r.len() {
                    d.nombre.push(0);
                }
                d.clave = Some(clave);
                Ok(())
            }
        }
    }

    fn escuchar(&self, h: &Hilo, cola: i32) -> Res<()> {
        if self.b.comun.tipo == tipo::DATAGRAMA {
            return Err(Errno::EOPNOTSUPP);
        }
        let yo = efectivas(h);
        let mut d = self.b.d.tomar();
        if d.clave.is_none() || d.unido {
            return Err(Errno::EINVAL);
        }
        // Linux deja una más que las pedidas.
        d.escucha = Some((cola as u32).min(4096) as usize);
        d.yo = yo;
        drop(d);
        self.b.comun.cola.despertar(ev::ESCRITURA);
        Ok(())
    }

    fn aceptar(&self, h: &Hilo, espera: bool) -> Res<(Box<dyn Protocolo>, Vec<u8>)> {
        if self.b.comun.tipo == tipo::DATAGRAMA {
            return Err(Errno::EOPNOTSUPP);
        }
        let plazo = self.b.comun.op.tomar().plazo_recibir;
        let uno = bloquear(h, &self.b.comun.cola, ev::LECTURA, espera, plazo, || {
            let mut d = self.b.d.tomar();
            if d.escucha.is_none() || d.sin_leer {
                return Some(Err(Errno::EINVAL));
            }
            d.pendientes.pop_front().map(Ok)
        })?;
        // Hay lugar para otra conexión.
        self.b.comun.cola.despertar(ev::ESCRITURA);
        let nombre = uno.d.tomar().nombre_par.clone();
        Ok((Box::new(SocketUnix { b: uno }), nombre))
    }

    fn conectar(&self, h: &Hilo, dir: &[u8], espera: bool) -> Res<()> {
        let clase = self.b.comun.tipo;
        if clase == tipo::DATAGRAMA {
            if dir.len() >= 2 && u16::from_le_bytes([dir[0], dir[1]]) == 0 {
                let mut d = self.b.d.tomar();
                d.par = None;
                d.nombre_par = sin_nombre();
                return Ok(());
            }
            let otro = destino(h, dir, clase, None)?;
            let (su_nombre, suyo, su_par) = {
                let d = otro.d.tomar();
                (d.nombre.clone(), d.yo.clone(), d.par.clone())
            };
            if su_par.is_some_and(|p| !Arc::ptr_eq(&p, &self.b)) {
                return Err(Errno::EPERM);
            }
            if self.b.comun.op.tomar().pasar_cred && self.b.d.tomar().clave.is_none() {
                ligar_solo(h, &self.b)?;
            }
            let viejo = {
                let mut d = self.b.d.tomar();
                d.unido = true;
                d.par_cerrado = false;
                d.nombre_par = su_nombre;
                d.otro = Some(suyo);
                d.par.replace(otro)
            };
            drop(viejo);
            return Ok(());
        }
        {
            let d = self.b.d.tomar();
            if d.escucha.is_some() {
                return Err(Errno::EINVAL);
            }
            if d.unido {
                return Err(Errno::EISCONN);
            }
        }
        let oyente = destino(h, dir, clase, None)?;
        if Arc::ptr_eq(&oyente, &self.b) {
            return Err(Errno::EINVAL);
        }
        if self.b.comun.op.tomar().pasar_cred && self.b.d.tomar().clave.is_none() {
            ligar_solo(h, &self.b)?;
        }
        let yo = efectivas(h);
        self.b.d.tomar().yo = yo;
        let plazo = self.b.comun.op.tomar().plazo_enviar;
        bloquear(h, &oyente.comun.cola, ev::ESCRITURA | ev::COLGADO, espera, plazo, || unir(&oyente, &self.b))
    }

    fn apagar(&self, _h: &Hilo, como: i32) -> Res<()> {
        let par = {
            let mut d = self.b.d.tomar();
            d.sin_leer |= como != 1;
            d.sin_escribir |= como != 0;
            d.par.clone()
        };
        if self.b.comun.tipo != tipo::DATAGRAMA
            && let Some(p) = par
        {
            {
                let mut d = p.d.tomar();
                if como != 0 {
                    d.par_callado = true;
                }
            }
            p.comun.cola.despertar(ev::LECTURA | ev::ESCRITURA | ev::PAR_COLGADO | ev::COLGADO);
        }
        self.b.comun.cola.despertar(ev::LECTURA | ev::ESCRITURA | ev::PAR_COLGADO | ev::COLGADO);
        Ok(())
    }

    fn enviar(&self, h: &Hilo, o: &mut Origen<'_>, e: &mut Envio, espera: bool) -> Res<usize> {
        if e.banderas & msg::OOB != 0 {
            return Err(Errno::EOPNOTSUPP);
        }
        let clase = self.b.comun.tipo;
        let flujo = clase == tipo::FLUJO;
        let mut descriptores = Vec::new();
        let mut cred = reales(h);
        for c in core::mem::take(&mut e.control) {
            match c {
                Control::Descriptores(v) => descriptores.extend(v),
                Control::Credencial(c) => cred = c,
                _ => return Err(Errno::EINVAL),
            }
        }
        let (par, unido, sin_escribir, nombre) = {
            let d = self.b.d.tomar();
            (d.par.clone(), d.unido, d.sin_escribir, d.nombre.clone())
        };
        if sin_escribir {
            return Err(Errno::EPIPE);
        }
        let destino_de = match &e.destino {
            Some(d) if clase == tipo::DATAGRAMA => destino(h, d, clase, par.as_ref())?,
            Some(_) if flujo => return Err(if unido { Errno::EISCONN } else { Errno::EOPNOTSUPP }),
            _ => match par {
                Some(p) => p,
                None if unido => return Err(if clase == tipo::DATAGRAMA { Errno::ECONNREFUSED } else { Errno::EPIPE }),
                None => return Err(Errno::ENOTCONN),
            },
        };
        let (limite, pasar_cred) = {
            let op = self.b.comun.op.tomar();
            (op.envio, op.pasar_cred)
        };
        // Quien pide credenciales recibe con nombre a quien le escribe.
        let mut nombre = nombre;
        if pasar_cred && self.b.d.tomar().clave.is_none() && clase == tipo::DATAGRAMA {
            ligar_solo(h, &self.b)?;
            nombre = self.b.d.tomar().nombre.clone();
        }
        let total = o.restante();
        if !flujo && total > limite {
            return Err(Errno::EMSGSIZE);
        }
        if flujo && total == 0 {
            return Ok(0);
        }
        let mut adjuntos = Some(Adjuntos::nuevos(descriptores)?);
        let plazo = self.b.comun.op.tomar().plazo_enviar;
        let desde = (clase == tipo::DATAGRAMA).then_some(self.b.as_ref());
        let mut hechos = 0;
        loop {
            let n = if flujo { (total - hechos).min(TROZO_ENVIO).min(limite) } else { total };
            let mut datos = alloc::vec![0u8; n];
            match o.sacar(&mut datos) {
                Ok(leidos) => datos.truncate(leidos),
                Err(_) if hechos > 0 => break,
                Err(x) => return Err(x),
            }
            let n = datos.len();
            // Lo que el filtro del otro descarta cuenta como mandado.
            if !flujo && !destino_de.comun.filtrar(&[], &mut datos) {
                return Ok(n);
            }
            let mut paquete = Some(Paquete { datos, desde: 0, adjuntos: adjuntos.take().unwrap_or_default(), cred, origen: nombre.clone() });
            let r = bloquear(h, &destino_de.comun.cola, ev::ESCRITURA | ev::COLGADO, espera, plazo, || {
                if self.b.d.tomar().sin_escribir {
                    return Some(Err(Errno::EPIPE));
                }
                Buzon::entregar(&destino_de, &mut paquete, limite, desde)
            });
            match r {
                Ok(()) => hechos += n,
                Err(_) if hechos > 0 => break,
                Err(x) => return Err(x),
            }
            if !flujo || hechos >= total {
                break;
            }
        }
        Ok(hechos)
    }

    fn recibir(&self, h: &Hilo, d: &mut Destino<'_>, banderas: u32, espera: bool) -> Res<Recibido> {
        if banderas & msg::OOB != 0 {
            return Err(Errno::EOPNOTSUPP);
        }
        let flujo = self.b.comun.tipo == tipo::FLUJO;
        let mirar = banderas & msg::PEEK != 0;
        let (pasar_cred, pasar_pidfd, plazo, minimo) = {
            let o = self.b.comun.op.tomar();
            (o.pasar_cred, o.pasar_pidfd, o.plazo_recibir, o.minimo.max(1) as usize)
        };
        let pedidos = d.restante();
        let quiere = if banderas & msg::WAITALL != 0 && !mirar { pedidos } else { minimo.min(pedidos) };
        let mut hechos = 0;
        let mut salida = Recibido::default();
        loop {
            let max = if flujo { d.restante().min(TROZO) } else { d.restante() };
            let r = bloquear(h, &self.b.comun.cola, ev::LECTURA | ev::ERROR, espera, plazo, || self.b.tomar(max, mirar, pasar_cred));
            let (datos, largo, descriptores, cred, origen) = match r {
                Ok(x) => x,
                Err(_) if hechos > 0 => break,
                Err(x) => return Err(x),
            };
            let vacio = datos.is_empty() && origen.is_empty();
            if !mirar && !vacio {
                self.b.hubo_lugar();
            }
            hechos += d.poner(&datos)?;
            salida.real = if flujo { hechos } else { largo };
            if !flujo && largo > datos.len() {
                salida.banderas |= msg::TRUNC;
            }
            if self.b.comun.tipo == tipo::PAQUETES && !vacio {
                salida.banderas |= msg::EOR;
            }
            if !vacio {
                if pasar_cred {
                    salida.control.push(Control::Credencial(cred));
                }
                if pasar_pidfd {
                    salida.control.push(Control::Pidfd(cred.pid));
                }
                if !flujo && origen.len() > 2 {
                    salida.nombre = Some(origen);
                }
            }
            let traia = !descriptores.is_empty();
            if traia {
                salida.control.push(Control::Descriptores(descriptores));
            }
            if !flujo || mirar || traia || vacio || hechos >= quiere {
                break;
            }
        }
        salida.n = hechos;
        Ok(salida)
    }

    fn nombre_propio(&self) -> Vec<u8> {
        self.b.d.tomar().nombre.clone()
    }

    fn nombre_par(&self) -> Res<Vec<u8>> {
        let d = self.b.d.tomar();
        if d.unido && (d.par.is_some() || self.b.comun.tipo != tipo::DATAGRAMA) {
            Ok(d.nombre_par.clone())
        } else {
            Err(Errno::ENOTCONN)
        }
    }

    fn opcion(&self, h: &Hilo, nivel: i32, nombre: i32) -> Option<Res<Vec<u8>>> {
        if nivel != sol::SOCKET || !matches!(nombre, so::PEERCRED | so::PEERGROUPS | so::PEERPIDFD) {
            return None;
        }
        let otro = {
            let d = self.b.d.tomar();
            if d.escucha.is_some() { Some(d.yo.clone()) } else { d.otro.clone() }
        };
        Some(match nombre {
            so::PEERCRED => {
                let c = otro.map_or(Credencial { pid: 0, uid: u32::MAX, gid: u32::MAX }, |o| o.cred);
                let mut v = h.visto(c.pid).to_le_bytes().to_vec();
                v.extend_from_slice(&espacios::uid_visto(h, c.uid).to_le_bytes());
                v.extend_from_slice(&espacios::gid_visto(h, c.gid).to_le_bytes());
                Ok(v)
            }
            so::PEERGROUPS => otro.ok_or(Errno::ENODATA).map(|o| {
                o.grupos.iter().flat_map(|g| espacios::gid_visto(h, *g).to_le_bytes()).collect()
            }),
            _ => otro.ok_or(Errno::ENODATA).and_then(|o| {
                let p = crate::proceso::TABLA.proceso(o.cred.pid).ok_or(Errno::ESRCH)?;
                let limite = h.proceso.limites.tomar().0[crate::sistema::limite::DESCRIPTORES].0;
                let abierto = Abierto::nuevo(crate::eventos::pidfd(&p), crate::archivo::o::LEER_ESCRIBIR, None);
                h.descriptores().poner(abierto, true, 0, limite).map(|fd| fd.to_le_bytes().to_vec())
            }),
        })
    }

    fn fijar_opcion(&self, _h: &Hilo, nivel: i32, nombre: i32, _valor: &[u8]) -> Option<Res<()>> {
        // `SO_PEERCRED` y compañía solo se leen.
        (nivel == sol::SOCKET && matches!(nombre, so::PEERCRED | so::PEERGROUPS | so::PEERPIDFD)).then_some(Err(Errno::ENOPROTOOPT))
    }

    fn listo(&self) -> u32 {
        let datagramas = self.b.comun.tipo == tipo::DATAGRAMA;
        let (mut e, par) = {
            let d = self.b.d.tomar();
            if d.escucha.is_some() {
                return if d.pendientes.is_empty() { 0 } else { ev::LECTURA };
            }
            if !datagramas && !d.unido {
                return ev::ESCRITURA | ev::COLGADO;
            }
            let mut e = 0;
            if !d.cola.is_empty() || d.sin_leer || (!datagramas && d.par_callado) {
                e |= ev::LECTURA;
            }
            if !datagramas && (d.sin_leer || d.par_callado) {
                e |= ev::PAR_COLGADO;
            }
            if !datagramas && (d.par_cerrado || (d.sin_escribir && d.par_callado)) {
                e |= ev::COLGADO;
            }
            (e, d.par.clone())
        };
        if self.b.comun.hay_error() {
            e |= ev::ERROR | ev::LECTURA;
        }
        let limite = self.b.comun.op.tomar().envio;
        if !par.is_some_and(|p| p.lleno(limite)) {
            e |= ev::ESCRITURA;
        }
        e
    }

    fn escuchando(&self) -> bool {
        self.b.d.tomar().escucha.is_some()
    }

    fn por_leer(&self) -> usize {
        let d = self.b.d.tomar();
        if self.b.comun.tipo == tipo::DATAGRAMA { d.cola.front().map_or(0, |p| p.datos.len()) } else { d.bytes }
    }

    fn por_enviar(&self) -> usize {
        let par = self.b.d.tomar().par.clone();
        par.map_or(0, |p| p.d.tomar().bytes)
    }
}

// --- El extremo de la personalidad ----------------------------------------

/// Un socket que escucha la propia personalidad. Soltarlo lo quita.
pub struct Escucha {
    b: Arc<Buzon>,
}

/// Una conexión que atiende la propia personalidad. Soltarla la cierra.
pub struct ConexionInterna {
    b: Arc<Buzon>,
}

/// Las rutas internas, para darles nodo en el árbol.
static INTERNAS: Mutex<Vec<(Weak<Buzon>, usize, Vec<u8>)>> = Mutex::new(Vec::new());

fn yo_mismo() -> DelOtro {
    let p = &crate::contexto::contexto().persona;
    DelOtro { cred: Credencial { pid: 1, uid: p.uid, gid: p.gid }, grupos: p.grupos.clone() }
}

/// Escucha en `ruta` (absoluta y sin enlaces, `/run/user/1000/wayland-0`) como
/// un socket de flujo de la distribución `mundo`.
pub fn escuchar_interno(mundo: &Mundo, ruta: &[u8]) -> Res<Escucha> {
    if !ruta.starts_with(b"/") || ruta.len() > 107 {
        return Err(Errno::EINVAL);
    }
    let yo = yo_mismo();
    let comun = Comun::nuevo(super::af::UNIX, tipo::FLUJO, 0, yo.cred.uid, yo.cred.gid);
    let b = nuevo_buzon(comun, yo);
    let clave = Clave::Interno(distribucion(mundo), ruta.to_vec());
    if !registrar(clave.clone(), &b) {
        return Err(Errno::EADDRINUSE);
    }
    {
        let mut d = b.d.tomar();
        d.nombre = con_nombre(ruta);
        d.clave = Some(clave);
        d.escucha = Some(128);
    }
    let mut v = INTERNAS.tomar();
    v.retain(|x| x.0.strong_count() != 0);
    v.push((Arc::downgrade(&b), distribucion(mundo), ruta.to_vec()));
    drop(v);
    Ok(Escucha { b })
}

/// Escucha en el nombre abstracto `nombre` de la distribución `mundo`.
pub fn escuchar_abstracto(mundo: &Mundo, nombre: &[u8]) -> Res<Escucha> {
    if nombre.len() > 107 {
        return Err(Errno::EINVAL);
    }
    let yo = yo_mismo();
    let comun = Comun::nuevo(super::af::UNIX, tipo::FLUJO, 0, yo.cred.uid, yo.cred.gid);
    let b = nuevo_buzon(comun, yo);
    let clave = clave_abstracta(mundo, nombre);
    if !registrar(clave.clone(), &b) {
        return Err(Errno::EADDRINUSE);
    }
    {
        let mut d = b.d.tomar();
        let mut completo = alloc::vec![0u8];
        completo.extend_from_slice(nombre);
        d.nombre = con_nombre(&completo);
        d.clave = Some(clave);
        d.escucha = Some(128);
    }
    Ok(Escucha { b })
}

fn como_descriptor(b: Arc<Buzon>) -> Arc<Abierto> {
    let socket = Socket { p: Box::new(SocketUnix { b }) };
    Abierto::nuevo(Arc::new(socket), crate::archivo::o::LEER_ESCRIBIR, None)
}

/// Un par de flujo ya unido: un extremo para la personalidad y otro para dárselo
/// a un programa.
pub fn par_interno() -> Res<(ConexionInterna, Arc<Abierto>)> {
    let yo = yo_mismo();
    let comun = || Comun::nuevo(super::af::UNIX, tipo::FLUJO, 0, yo.cred.uid, yo.cred.gid);
    let (mio, suyo) = (nuevo_buzon(comun(), yo.clone()), nuevo_buzon(comun(), yo.clone()));
    for (x, y) in [(&mio, &suyo), (&suyo, &mio)] {
        let mut d = x.d.tomar();
        d.par = Some(y.clone());
        d.unido = true;
        d.otro = Some(yo.clone());
    }
    Ok((ConexionInterna { b: mio }, como_descriptor(suyo)))
}

/// Pone en el árbol el nodo de cada socket interno de la distribución de `h`,
/// para que `stat` y `ls` lo vean. Se llama antes de arrancar un programa;
/// conectar funciona aunque no se llame.
pub fn crear_nodos_internos(h: &Hilo) {
    let de = distribucion(&h.proceso.mundo);
    let rutas: Vec<Vec<u8>> = INTERNAS.tomar().iter().filter(|x| x.1 == de && x.0.strong_count() != 0).map(|x| x.2.clone()).collect();
    for ruta in rutas {
        // La carpeta del socket (`/tmp/.X11-unix`) puede no estar todavía.
        if let Some(i) = ruta.iter().rposition(|b| *b == b'/').filter(|i| *i > 0)
            && let Ok((padre, nombre)) = crate::archivos::rutas::resolver_padre(h, ACTUAL, &ruta[..i])
        {
            // Lo normal es que ya esté.
            let _ = padre.nodo.crear(h, &nombre, modo::DIRECTORIO | 0o1777, 0);
        }
        if let Ok((padre, nombre)) = crate::archivos::rutas::resolver_padre(h, ACTUAL, &ruta) {
            // Si ya está, o la carpeta no deja, se conecta igual por la ruta.
            let _ = padre.nodo.crear(h, &nombre, modo::SOCKET | 0o700, 0);
        }
    }
}

impl Escucha {
    /// El mismo socket como descriptor, para que un programa lo atienda. Se
    /// cierra al soltarlo: quien lo pide lo conserva mientras viva la escucha.
    pub fn abierto(&self) -> Arc<Abierto> {
        como_descriptor(self.b.clone())
    }

    /// Despierta cuando llega una conexión.
    pub fn cola(&self) -> &Cola {
        &self.b.comun.cola
    }

    pub fn hay_pendientes(&self) -> bool {
        !self.b.d.tomar().pendientes.is_empty()
    }

    /// Una conexión desde la propia personalidad, que queda esperando a que la
    /// acepten.
    pub fn conectar(&self) -> Res<ConexionInterna> {
        let yo = yo_mismo();
        let mio = nuevo_buzon(Comun::nuevo(super::af::UNIX, tipo::FLUJO, 0, yo.cred.uid, yo.cred.gid), yo);
        unir(&self.b, &mio).unwrap_or(Err(Errno::EAGAIN))?;
        Ok(ConexionInterna { b: mio })
    }

    pub fn aceptar(&self) -> Option<ConexionInterna> {
        let uno = self.b.d.tomar().pendientes.pop_front()?;
        self.b.comun.cola.despertar(ev::ESCRITURA);
        Some(ConexionInterna { b: uno })
    }
}

impl ConexionInterna {
    /// Despierta cuando llega algo, hay lugar para escribir o el otro cierra.
    pub fn cola(&self) -> &Cola {
        &self.b.comun.cola
    }

    /// `ev::*` de lo que está listo ahora.
    pub fn listo(&self) -> u32 {
        let (mut e, par) = {
            let d = self.b.d.tomar();
            let mut e = 0;
            if !d.cola.is_empty() || d.par_callado {
                e |= ev::LECTURA;
            }
            if d.par_cerrado {
                e |= ev::COLGADO;
            }
            (e, d.par.clone())
        };
        let limite = self.b.comun.op.tomar().envio;
        if !par.is_some_and(|p| p.lleno(limite)) {
            e |= ev::ESCRITURA;
        }
        e
    }

    /// El proceso y la persona del otro extremo.
    pub fn credenciales(&self) -> (i32, u32, u32) {
        self.b.d.tomar().otro.as_ref().map_or((0, u32::MAX, u32::MAX), |o| (o.cred.pid, o.cred.uid, o.cred.gid))
    }

    /// Lee sin esperar (`EAGAIN` si no hay nada) hasta llenar `destino`, con los
    /// descriptores que vengan. 0 bytes = el otro cerró.
    pub fn leer(&self, destino: &mut [u8]) -> Res<(usize, Vec<Arc<Abierto>>)> {
        let (datos, _, descriptores, _, _) = self.b.tomar(destino.len(), false, false).unwrap_or(Err(Errno::EAGAIN))?;
        destino[..datos.len()].copy_from_slice(&datos);
        if !datos.is_empty() {
            self.b.hubo_lugar();
        }
        Ok((datos.len(), descriptores))
    }

    /// Escribe sin esperar: cuánto entró (`EAGAIN` si nada). Los descriptores
    /// van con el primer byte.
    pub fn escribir(&self, datos: &[u8], descriptores: Vec<Arc<Abierto>>) -> Res<usize> {
        let par = self.b.d.tomar().par.clone().ok_or(Errno::EPIPE)?;
        if datos.is_empty() {
            return Ok(0);
        }
        let limite = self.b.comun.op.tomar().envio;
        let yo = yo_mismo().cred;
        let nombre = self.b.d.tomar().nombre.clone();
        let mut adjuntos = Some(Adjuntos::nuevos(descriptores)?);
        let mut hechos = 0;
        for trozo in datos.chunks(TROZO_ENVIO) {
            let mut p = Some(Paquete {
                datos: trozo.to_vec(),
                desde: 0,
                adjuntos: adjuntos.take().unwrap_or_default(),
                cred: yo,
                origen: nombre.clone(),
            });
            match Buzon::entregar(&par, &mut p, limite, None) {
                Some(Ok(())) => hechos += trozo.len(),
                Some(Err(e)) if hechos == 0 => return Err(e),
                None if hechos == 0 => return Err(Errno::EAGAIN),
                _ => break,
            }
        }
        Ok(hechos)
    }
}

impl Drop for Escucha {
    fn drop(&mut self) {
        self.b.cerrar();
    }
}

impl Drop for ConexionInterna {
    fn drop(&mut self) {
        self.b.cerrar();
    }
}
