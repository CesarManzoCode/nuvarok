//! AIO de Linux (`io_setup` y familia). Lecturas y escrituras se hacen al
//! enviarlas, como Linux con archivos sin `O_DIRECT`; `IOCB_CMD_POLL` queda
//! esperando en las colas del archivo.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca::sinc::Mutex;

use super::base;
use super::contadores::EventFd;
use crate::archivo::Abierto;
use crate::errno::{Errno, Res};
use crate::espera::{Avisable, Cola, ev};
use crate::hilo::Hilo;
use crate::memoria::EspacioLinux;
use crate::usuario::{self, Destino, Origen};

const LEER: u16 = 0;
const ESCRIBIR: u16 = 1;
const ASEGURAR: u16 = 2;
const ASEGURAR_DATOS: u16 = 3;
const SONDEAR: u16 = 5;
const NADA: u16 = 6;
const LEER_VECTOR: u16 = 7;
const ESCRIBIR_VECTOR: u16 = 8;
/// `IOCB_FLAG_RESFD`.
const CON_EVENTFD: u32 = 1;
const MAXIMO: u32 = 65536;
const LARGO_PAGINA: u64 = 4096;

/// `struct io_event`.
type Resultado = [u64; 4];

struct Contexto {
    maximo: usize,
    hechos: Mutex<VecDeque<Resultado>>,
    pendientes: Mutex<Vec<Arc<Sondeo>>>,
    cola: Cola,
}

/// Un `IOCB_CMD_POLL` sin cumplir.
struct Sondeo {
    yo: Weak<Sondeo>,
    contexto: Weak<Contexto>,
    /// Dirección de su `iocb`, con la que se cancela.
    iocb: u64,
    dato: u64,
    quiere: u32,
    abierto: Arc<Abierto>,
    senal: Option<Arc<Abierto>>,
    cumplido: AtomicBool,
    inscripciones: Mutex<Vec<u64>>,
}

/// Contextos por `(espacio, dirección)`.
static CONTEXTOS: Mutex<BTreeMap<(u64, u64), Arc<Contexto>>> = Mutex::new(BTreeMap::new());

fn contexto(h: &Hilo, id: u64) -> Res<Arc<Contexto>> {
    CONTEXTOS.tomar().get(&(h.memoria().id, id)).cloned().ok_or(Errno::EINVAL)
}

fn completar(c: &Contexto, r: Resultado, senal: Option<&Arc<Abierto>>) {
    c.hechos.tomar().push_back(r);
    if let Some(e) = senal.and_then(|a| a.archivo.como_cualquiera().downcast_ref::<EventFd>()) {
        e.sumar(1);
    }
    c.cola.despertar(ev::LECTURA);
}

impl Sondeo {
    fn cumplir(&self, eventos: u32) {
        if self.cumplido.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(c) = self.contexto.upgrade() else { return };
        c.pendientes.tomar().retain(|s| !core::ptr::eq(Arc::as_ptr(s), self));
        completar(&c, [self.dato, self.iocb, u64::from(eventos), 0], self.senal.as_ref());
    }
}

impl Avisable for Sondeo {
    fn avisar(&self, eventos: u32) {
        let dados = eventos & self.quiere;
        if dados != 0 {
            self.cumplir(dados);
        }
    }
}

/// Lo quita de las colas.
fn soltar(s: &Sondeo) {
    let ids = core::mem::take(&mut *s.inscripciones.tomar());
    for (c, id) in s.abierto.archivo.colas().iter().zip(ids) {
        c.quitar(id);
    }
}

pub fn io_setup(h: &Hilo, maximo: u32, dir: u64) -> Res {
    if usuario::leer::<u64>(dir)? != 0 || maximo == 0 {
        return Err(Errno::EINVAL);
    }
    if maximo > MAXIMO {
        return Err(Errno::EAGAIN);
    }
    // El identificador es una página del programa: `libaio` la lee como un
    // anillo, y con el número mágico en cero llama al sistema.
    const PROTECCION: u32 = 3;
    const PRIVADA_ANONIMA: u32 = 0x22;
    let id = crate::memoria::llamadas::mapear(h, 0, LARGO_PAGINA, PROTECCION, PRIVADA_ANONIMA, None)?;
    let c = Arc::new(Contexto {
        maximo: maximo as usize,
        hechos: Mutex::new(VecDeque::new()),
        pendientes: Mutex::new(Vec::new()),
        cola: Cola::nueva(),
    });
    CONTEXTOS.tomar().insert((h.memoria().id, id), c);
    if let Err(e) = usuario::escribir(dir, &id) {
        let _ = io_destroy(h, id);
        return Err(e);
    }
    Ok(0)
}

fn cerrar(c: &Contexto) {
    let pendientes = core::mem::take(&mut *c.pendientes.tomar());
    for s in &pendientes {
        soltar(s);
    }
}

pub fn io_destroy(h: &Hilo, id: u64) -> Res {
    let c = CONTEXTOS.tomar().remove(&(h.memoria().id, id)).ok_or(Errno::EINVAL)?;
    cerrar(&c);
    // El programa pudo haberla desmapeado ya.
    let _ = h.memoria().desmapear(id, LARGO_PAGINA);
    Ok(0)
}

pub fn al_soltar_espacio(e: &EspacioLinux) {
    let mut idos = Vec::new();
    CONTEXTOS.tomar().retain(|(espacio, _), c| {
        if *espacio == e.id {
            idos.push(c.clone());
        }
        *espacio != e.id
    });
    for c in idos {
        cerrar(&c);
    }
}

/// Un `iocb` ya leído.
struct Pedido {
    dato: u64,
    orden: u16,
    fd: i32,
    dir: u64,
    largo: u64,
    posicion: i64,
}

fn hacer(h: &Hilo, a: &Abierto, p: &Pedido) -> Res {
    let posicion = if a.archivo.posicionable() {
        u64::try_from(p.posicion).map_err(|_| Errno::EINVAL)?
    } else {
        0
    };
    let tramos = || usuario::leer_iovec(p.dir, usize::try_from(p.largo).map_err(|_| Errno::EINVAL)?);
    let n = match p.orden {
        LEER | LEER_VECTOR => {
            if !a.puede_leer() {
                return Err(Errno::EBADF);
            }
            let mut d = if p.orden == LEER {
                Destino::programa(p.dir, p.largo as usize)?
            } else {
                Destino::tramos(&tramos()?)
            };
            a.archivo.leer(h, posicion, &mut d, a.espera())?
        }
        ESCRIBIR | ESCRIBIR_VECTOR => {
            if !a.puede_escribir() {
                return Err(Errno::EBADF);
            }
            let mut o = if p.orden == ESCRIBIR {
                Origen::programa(p.dir, p.largo as usize)?
            } else {
                Origen::tramos(&tramos()?)
            };
            if a.banderas() & crate::archivo::o::AGREGAR != 0 && a.archivo.posicionable() {
                a.archivo.agregar(h, &mut o, a.espera())?.0
            } else {
                a.archivo.escribir(h, posicion, &mut o, a.espera())?
            }
        }
        ASEGURAR | ASEGURAR_DATOS => {
            a.archivo.asegurar(h, p.orden == ASEGURAR_DATOS)?;
            0
        }
        _ => return Err(Errno::EINVAL),
    };
    Ok(n as i64)
}

fn enviar(h: &Hilo, c: &Arc<Contexto>, iocb: u64) -> Res<()> {
    let [dato, _, orden_fd, dir, largo, posicion, _, banderas_fd] = usuario::leer::<[u64; 8]>(iocb)?;
    let p = Pedido { dato, orden: orden_fd as u16, fd: (orden_fd >> 32) as i32, dir, largo, posicion: posicion as i64 };
    let a = base::abierto(h, p.fd)?;
    let senal = if banderas_fd as u32 & CON_EVENTFD != 0 {
        let e = base::abierto(h, (banderas_fd >> 32) as i32)?;
        base::como::<EventFd>(&e)?;
        Some(e)
    } else {
        None
    };
    if c.hechos.tomar().len() + c.pendientes.tomar().len() >= c.maximo {
        return Err(Errno::EAGAIN);
    }
    match p.orden {
        NADA => completar(c, [p.dato, iocb, 0, 0], senal.as_ref()),
        SONDEAR => {
            let quiere = p.dir as u32 & 0xffff | ev::ERROR | ev::COLGADO;
            let colas = a.archivo.colas();
            if colas.is_empty() {
                return Err(Errno::EINVAL);
            }
            let s = Arc::new_cyclic(|yo| Sondeo {
                yo: yo.clone(),
                contexto: Arc::downgrade(c),
                iocb,
                dato: p.dato,
                quiere,
                abierto: a.clone(),
                senal,
                cumplido: AtomicBool::new(false),
                inscripciones: Mutex::new(Vec::new()),
            });
            c.pendientes.tomar().push(s.clone());
            let quien: Weak<dyn Avisable> = s.yo.clone();
            let ids = colas.iter().map(|k| k.anotar(quiere, quien.clone())).collect();
            *s.inscripciones.tomar() = ids;
            let ya = a.archivo.listo(h) & quiere;
            if ya != 0 {
                s.cumplir(ya);
                soltar(&s);
            }
        }
        _ => {
            let r = hacer(h, &a, &p);
            let r = match r {
                Err(e) if e.0 >= Errno::REINICIAR.0 => Err(Errno::EINTR),
                r => r,
            };
            let res = r.unwrap_or_else(|e| -i64::from(e.0));
            completar(c, [p.dato, iocb, res as u64, 0], senal.as_ref());
        }
    }
    Ok(())
}

pub fn io_submit(h: &Hilo, id: u64, cuantos: i64, dir: u64) -> Res {
    let c = contexto(h, id)?;
    let cuantos = usize::try_from(cuantos).map_err(|_| Errno::EINVAL)?.min(c.maximo);
    let punteros = usuario::leer_lista::<u64>(dir, cuantos)?;
    for (i, p) in punteros.iter().enumerate() {
        if let Err(e) = enviar(h, &c, *p) {
            return if i == 0 { Err(e) } else { Ok(i as i64) };
        }
    }
    Ok(cuantos as i64)
}

pub fn io_cancel(h: &Hilo, id: u64, iocb: u64, resultado: u64) -> Res {
    let c = contexto(h, id)?;
    let s = c.pendientes.tomar().iter().find(|s| s.iocb == iocb).cloned().ok_or(Errno::EINVAL)?;
    usuario::comprobar(resultado, 32)?;
    soltar(&s);
    s.cumplir(0);
    Err(Errno::EINPROGRESS)
}

pub fn io_getevents(h: &Hilo, id: u64, minimo: i64, maximo: i64, dir: u64, tiempo: u64, mascara: u64) -> Res {
    let c = contexto(h, id)?;
    if minimo < 0 || maximo < 0 || minimo > maximo {
        return Err(Errno::EINVAL);
    }
    let plazo = if tiempo == 0 { None } else { Some(base::dentro_de(base::leer_ns(tiempo)?)) };
    if mascara != 0 {
        let [m, largo] = usuario::leer::<[u64; 2]>(mascara)?;
        if m != 0 {
            crate::senales::con_mascara(h, m, largo)?;
        }
    }
    let minimo = (minimo as u64).min(c.maximo as u64) as usize;
    let maximo = (maximo as u64).min(c.maximo as u64) as usize;
    let mut dados = 0;
    let r = base::esperar_o_plazo(h, &[(&c.cola, ev::LECTURA)], plazo, || {
        while dados < maximo {
            let Some(r) = c.hechos.tomar().pop_front() else { break };
            if let Err(e) = usuario::escribir(dir.wrapping_add((dados * 32) as u64), &r) {
                c.hechos.tomar().push_front(r);
                return Some(Err(e));
            }
            dados += 1;
        }
        (dados >= minimo).then_some(Ok(()))
    });
    match r {
        Err(e) if dados == 0 => Err(base::sin_repetir(e)),
        _ => Ok(dados as i64),
    }
}
