//! `epoll`. Cada interés se anota en las colas de su archivo y, cuando lo
//! avisan, entra una vez en la lista de listos: esperar cuesta lo que hay
//! listo, no lo vigilado.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use biblioteca::sinc::Mutex;
use biblioteca::tiempo::Instante;

use super::base;
use crate::archivo::{Abierto, Archivo, Estado, o};
use crate::errno::{Errno, Res};
use crate::espera::{Avisable, Cola, ev};
use crate::hilo::Hilo;
use crate::proceso::TABLA;
use crate::usuario;

const EXCLUSIVO: u32 = 1 << 28;
const DESPIERTA: u32 = 1 << 29;
const UNA_VEZ: u32 = 1 << 30;
const BORDE: u32 = 1 << 31;
const MODOS: u32 = EXCLUSIVO | DESPIERTA | UNA_VEZ | BORDE;
const CON_EXCLUSIVO: u32 = ev::ENTRADA | ev::SALIDA | ev::ERROR | ev::COLGADO | DESPIERTA | BORDE | EXCLUSIVO;
/// Cuántos `epoll` puede haber uno dentro de otro.
const PROFUNDIDAD: u32 = 5;
const TAMANO_EVENTO: u64 = 12;

/// Un interés.
struct Interes {
    /// A sí mismo, para entrar en la lista de listos.
    yo: Weak<Interes>,
    epoll: Weak<Nucleo>,
    abierto: Weak<Abierto>,
    eventos: AtomicU32,
    datos: AtomicU64,
    en_lista: AtomicBool,
    /// Falso tras quitarlo o, con `EPOLLONESHOT`, tras darlo.
    activo: AtomicBool,
    inscripciones: Mutex<Vec<u64>>,
    /// Quién lo anotó: las colas de `signalfd` son las suyas.
    hilo: Weak<Hilo>,
}

struct Intereses {
    todos: BTreeMap<(i32, usize), Arc<Interes>>,
    listos: VecDeque<Arc<Interes>>,
    /// Con tantos se barren los de abiertos que ya no existen.
    barrer: usize,
}

struct Nucleo {
    intereses: Mutex<Intereses>,
    cola: Cola,
    esperando: AtomicU32,
}

pub struct Epoll {
    nucleo: Arc<Nucleo>,
}

/// Cambios de `epoll` dentro de `epoll`, de uno en uno para no cerrar un ciclo.
static ANIDAR: Mutex<()> = Mutex::new(());

impl Nucleo {
    fn encolar(&self, i: &Arc<Interes>) -> bool {
        if i.en_lista.swap(true, Ordering::SeqCst) {
            return false;
        }
        self.intereses.tomar().listos.push_back(i.clone());
        true
    }
}

impl Avisable for Interes {
    fn avisar(&self, _eventos: u32) {
        if !self.activo.load(Ordering::SeqCst) {
            return;
        }
        if let (Some(n), Some(yo)) = (self.epoll.upgrade(), self.yo.upgrade()) {
            n.encolar(&yo);
            n.cola.despertar(ev::LECTURA);
        }
    }
}

/// Lo que se avisa de un interés ahora.
fn listo_de(h: &Hilo, i: &Interes, a: &Abierto) -> u32 {
    let quiere = i.eventos.load(Ordering::SeqCst) & !MODOS | ev::ERROR | ev::COLGADO;
    a.archivo.listo(h) & quiere
}

fn anotar(h: &Hilo, i: &Arc<Interes>, a: &Abierto) {
    let quien: Arc<dyn Avisable> = i.clone();
    let quien = Arc::downgrade(&quien);
    let eventos = i.eventos.load(Ordering::SeqCst) & !MODOS;
    let ids = base::colas_de(h, &*a.archivo).iter().map(|c| c.anotar(eventos, quien.clone())).collect();
    *i.inscripciones.tomar() = ids;
}

fn borrar(i: &Interes) {
    i.activo.store(false, Ordering::SeqCst);
    let ids = core::mem::take(&mut *i.inscripciones.tomar());
    if let Some(a) = i.abierto.upgrade() {
        let anoto = i.hilo.upgrade();
        let colas = match &anoto {
            Some(h) => base::colas_de(h, &*a.archivo),
            None => a.archivo.colas(),
        };
        for (c, id) in colas.iter().zip(ids) {
            c.quitar(id);
        }
    }
}

impl Drop for Epoll {
    fn drop(&mut self) {
        let todos = core::mem::take(&mut self.nucleo.intereses.tomar().todos);
        for i in todos.values() {
            borrar(i);
        }
        self.nucleo.intereses.tomar().listos.clear();
    }
}

/// `desde` contiene a `buscado`, directa o indirectamente, o pasa de `PROFUNDIDAD`.
fn contiene(desde: &Nucleo, buscado: &Nucleo, nivel: u32) -> bool {
    if nivel >= PROFUNDIDAD {
        return true;
    }
    let dentro: Vec<Arc<Abierto>> = desde.intereses.tomar().todos.values().filter_map(|i| i.abierto.upgrade()).collect();
    dentro.iter().filter_map(|a| a.archivo.como_cualquiera().downcast_ref::<Epoll>()).any(|e| {
        core::ptr::eq(Arc::as_ptr(&e.nucleo), buscado) || contiene(&e.nucleo, buscado, nivel + 1)
    })
}

impl Archivo for Epoll {
    fn estado(&self, h: &Hilo) -> Res<Estado> {
        Ok(base::estado_sin_tipo(h))
    }

    fn listo(&self, h: &Hilo) -> u32 {
        let listos: Vec<Arc<Interes>> = self.nucleo.intereses.tomar().listos.iter().cloned().collect();
        let hay = listos
            .iter()
            .any(|i| i.activo.load(Ordering::SeqCst) && i.abierto.upgrade().is_some_and(|a| listo_de(h, i, &a) != 0));
        if hay { ev::LECTURA } else { 0 }
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.nucleo.cola]
    }

    fn nombre(&self) -> String {
        base::nombre_anonimo("[eventpoll]")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

pub fn crear(h: &Hilo, banderas: u32) -> Res {
    if banderas & !o::CERRAR_AL_EJECUTAR != 0 {
        return Err(Errno::EINVAL);
    }
    let nucleo = Arc::new(Nucleo {
        intereses: Mutex::new(Intereses { todos: BTreeMap::new(), listos: VecDeque::new(), barrer: 64 }),
        cola: Cola::nueva(),
        esperando: AtomicU32::new(0),
    });
    base::poner(h, Arc::new(Epoll { nucleo }), o::LEER_ESCRIBIR, banderas)
}

pub fn crear_viejo(h: &Hilo, tamano: i32) -> Res {
    if tamano <= 0 {
        return Err(Errno::EINVAL);
    }
    crear(h, 0)
}

pub fn controlar(h: &Hilo, epfd: i32, orden: i32, fd: i32, dir: u64) -> Res {
    const AGREGAR: i32 = 1;
    const QUITAR: i32 = 2;
    const CAMBIAR: i32 = 3;
    let (eventos, datos) = if orden == QUITAR {
        (0, 0)
    } else {
        let [a, b, c] = usuario::leer::<[u32; 3]>(dir)?;
        (a, u64::from(b) | u64::from(c) << 32)
    };
    let ea = base::abierto(h, epfd)?;
    let objetivo = base::abierto(h, fd)?;
    if base::colas_de(h, &*objetivo.archivo).is_empty() {
        return Err(Errno::EPERM);
    }
    if Arc::ptr_eq(&ea, &objetivo) {
        return Err(Errno::EINVAL);
    }
    let e = base::como::<Epoll>(&ea)?;
    let anidado = objetivo.archivo.como_cualquiera().downcast_ref::<Epoll>();
    if eventos & EXCLUSIVO != 0 && (orden != AGREGAR || anidado.is_some() || eventos & !CON_EXCLUSIVO != 0) {
        return Err(Errno::EINVAL);
    }
    let n = &e.nucleo;
    let clave = (fd, Arc::as_ptr(&objetivo) as usize);
    match orden {
        AGREGAR => {
            let _turno = anidado.map(|_| ANIDAR.tomar());
            if let Some(dentro) = anidado
                && (Arc::ptr_eq(&dentro.nucleo, n) || contiene(&dentro.nucleo, n, 1))
            {
                return Err(Errno::ELOOP);
            }
            let i = Arc::new_cyclic(|yo| Interes {
                yo: yo.clone(),
                epoll: Arc::downgrade(n),
                abierto: Arc::downgrade(&objetivo),
                eventos: AtomicU32::new(eventos | ev::ERROR | ev::COLGADO),
                datos: AtomicU64::new(datos),
                en_lista: AtomicBool::new(false),
                activo: AtomicBool::new(true),
                inscripciones: Mutex::new(Vec::new()),
                hilo: TABLA.hilo(h.tid).map_or_else(Weak::new, |h| Arc::downgrade(&h)),
            });
            let muertos = {
                let mut g = n.intereses.tomar();
                if g.todos.contains_key(&clave) {
                    return Err(Errno::EEXIST);
                }
                let mut muertos = Vec::new();
                if g.todos.len() >= g.barrer {
                    g.todos.retain(|_, i| {
                        let vivo = i.abierto.strong_count() > 0;
                        if !vivo {
                            muertos.push(i.clone());
                        }
                        vivo
                    });
                    g.barrer = (g.todos.len() * 2).max(64);
                }
                g.todos.insert(clave, i.clone());
                muertos
            };
            muertos.iter().for_each(|i| borrar(i));
            anotar(h, &i, &objetivo);
            if listo_de(h, &i, &objetivo) != 0 && n.encolar(&i) {
                n.cola.despertar(ev::LECTURA);
            }
        }
        QUITAR => {
            let i = n.intereses.tomar().todos.remove(&clave).ok_or(Errno::ENOENT)?;
            borrar(&i);
        }
        CAMBIAR => {
            let i = n.intereses.tomar().todos.get(&clave).cloned().ok_or(Errno::ENOENT)?;
            if i.eventos.load(Ordering::SeqCst) & EXCLUSIVO != 0 {
                return Err(Errno::EINVAL);
            }
            borrar(&i);
            i.eventos.store(eventos | ev::ERROR | ev::COLGADO, Ordering::SeqCst);
            i.datos.store(datos, Ordering::SeqCst);
            i.activo.store(true, Ordering::SeqCst);
            anotar(h, &i, &objetivo);
            if listo_de(h, &i, &objetivo) != 0 {
                n.encolar(&i);
                n.cola.despertar(ev::LECTURA);
            }
        }
        _ => return Err(Errno::EINVAL),
    }
    Ok(0)
}

/// Saca hasta `maximo` eventos a `dir`; devuelve cuántos.
fn cosechar(h: &Hilo, n: &Nucleo, dir: u64, maximo: usize) -> Res<usize> {
    let mut dados = 0;
    let mut vueltas = n.intereses.tomar().listos.len();
    let mut de_nuevo: Vec<Arc<Interes>> = Vec::new();
    let mut fallo = None;
    while dados < maximo && vueltas > 0 {
        vueltas -= 1;
        let Some(i) = n.intereses.tomar().listos.pop_front() else { break };
        // Antes de mirar: un aviso mientras tanto lo vuelve a encolar.
        i.en_lista.store(false, Ordering::SeqCst);
        if !i.activo.load(Ordering::SeqCst) {
            continue;
        }
        let Some(a) = i.abierto.upgrade() else {
            i.activo.store(false, Ordering::SeqCst);
            n.intereses.tomar().todos.retain(|_, x| !Arc::ptr_eq(x, &i));
            continue;
        };
        let visto = listo_de(h, &i, &a);
        if visto == 0 {
            continue;
        }
        let datos = i.datos.load(Ordering::SeqCst);
        let evento = [visto, datos as u32, (datos >> 32) as u32];
        if let Err(e) = usuario::escribir(dir + dados as u64 * TAMANO_EVENTO, &evento) {
            fallo = Some(e);
            de_nuevo.push(i);
            break;
        }
        dados += 1;
        let eventos = i.eventos.load(Ordering::SeqCst);
        if eventos & UNA_VEZ != 0 {
            i.activo.store(false, Ordering::SeqCst);
        } else if eventos & BORDE == 0 {
            de_nuevo.push(i);
        }
    }
    let mut quedan = false;
    for i in &de_nuevo {
        quedan |= n.encolar(i);
    }
    // Además de quien cosecha, hay otro dormido que puede llevárselos.
    if quedan && n.esperando.load(Ordering::SeqCst) > 1 {
        n.cola.despertar(ev::LECTURA);
    }
    match fallo {
        Some(e) if dados == 0 => Err(e),
        _ => Ok(dados),
    }
}

fn aguardar(h: &Hilo, epfd: i32, dir: u64, maximo: i32, plazo: Option<Instante>, mascara: u64, largo: u64) -> Res {
    let maximo = usize::try_from(maximo).ok().filter(|m| (1..=i32::MAX as usize / 12).contains(m)).ok_or(Errno::EINVAL)?;
    usuario::comprobar(dir, maximo * TAMANO_EVENTO as usize)?;
    let a = base::abierto(h, epfd)?;
    let e = base::como::<Epoll>(&a)?;
    if mascara != 0 {
        crate::senales::con_mascara(h, mascara, largo)?;
    }
    let n = &e.nucleo;
    n.esperando.fetch_add(1, Ordering::SeqCst);
    let r = base::esperar_o_plazo(h, &[(&n.cola, ev::LECTURA)], plazo, || match cosechar(h, n, dir, maximo) {
        Ok(0) => None,
        r => Some(r),
    });
    n.esperando.fetch_sub(1, Ordering::SeqCst);
    r.map(|n| n.unwrap_or(0) as i64).map_err(base::sin_repetir)
}

pub fn esperar_ms(h: &Hilo, epfd: i32, dir: u64, maximo: i32, ms: i32, mascara: u64, largo: u64) -> Res {
    let plazo = (ms >= 0).then(|| base::dentro_de(i64::from(ms) * 1_000_000));
    aguardar(h, epfd, dir, maximo, plazo, mascara, largo)
}

pub fn esperar_ts(h: &Hilo, epfd: i32, dir: u64, maximo: i32, tiempo: u64, mascara: u64, largo: u64) -> Res {
    let plazo = if tiempo == 0 { None } else { Some(base::dentro_de(base::leer_ns(tiempo)?)) };
    aguardar(h, epfd, dir, maximo, plazo, mascara, largo)
}
