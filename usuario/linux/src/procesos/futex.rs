//! `futex` y sus variantes. Todo pasa en la personalidad: quien espera se
//! anota en un cubo por la clave de su palabra (`ClaveFutex`) y duerme en su
//! timbre. La palabra se compara con el cubo tomado, y quien despierta la
//! cambió antes de tomarlo: así no se pierde ningún aviso.
//!
//! Orden de candados: cubos (por índice) → los de `memoria`. Nada duerme con
//! un cubo tomado.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use biblioteca as nv;
use nv::sinc::Mutex;
use nv::tiempo::Instante;

use super::copia::{actualizar32, cambiar32, leer32};
use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::hilo::{Hilo, Timbre};
use crate::memoria::ClaveFutex;
use crate::proceso::TABLA;
use crate::usuario;

/// Partes de la palabra de un candado con dueño.
const HAY_ESPERANDO: u32 = 0x8000_0000;
const DUENO_MURIO: u32 = 0x4000_0000;
const DUENO: u32 = 0x3FFF_FFFF;

const TODOS_LOS_BITS: u32 = u32::MAX;

/// Lo que dice `Esperador::hecho`: 0 = espera; n + 1 = lo despertó la entrada
/// n; esto = el dueño de su candado murió y le toca tomarlo.
const HEREDA: u32 = u32::MAX;

const CUBOS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Clase {
    Normal,
    /// Espera un candado con dueño: se lo entregan.
    Candado,
    /// `WAIT_REQUEUE_PI`: pasará a esperar el candado de esta clave.
    Pasara(ClaveFutex, u64),
}

struct Esperador {
    tid: i32,
    /// Como lo escribe su programa en la palabra de un candado.
    visto: i32,
    timbre: Arc<Timbre>,
    hecho: AtomicU32,
    /// Cubo donde está. Cambia con el viejo y el nuevo tomados.
    cubo: AtomicUsize,
    /// Quién tiene el candado que espera, con su número de la distribución.
    dueno: AtomicU32,
}

struct Entrada {
    clave: ClaveFutex,
    mascara: u32,
    clase: Clase,
    /// Cuál es entre las de su espera (`futex_waitv`).
    indice: u32,
    quien: Arc<Esperador>,
}

type Cubo = Vec<Entrada>;

static TABLA_CUBOS: [Mutex<Cubo>; CUBOS] = [const { Mutex::new(Vec::new()) }; CUBOS];
/// Cuántos esperan un candado con dueño: sin ninguno, morir no busca.
static CON_DUENO: AtomicUsize = AtomicUsize::new(0);

fn cubo_de(c: &ClaveFutex) -> usize {
    let (a, b) = match *c {
        ClaveFutex::Privada { espacio, direccion } => (espacio, direccion),
        ClaveFutex::Compartida { memoria, desplazamiento } => (memoria.rotate_left(32), desplazamiento),
    };
    let x = (a.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (b >> 2)).wrapping_mul(0xD6E8_FEB8_6659_FD93);
    (x >> 48) as usize % CUBOS
}

impl Esperador {
    fn nuevo(h: &Hilo) -> Arc<Esperador> {
        Arc::new(Esperador {
            tid: h.tid,
            visto: h.tid_visto,
            timbre: h.timbre.clone(),
            hecho: AtomicU32::new(0),
            cubo: AtomicUsize::new(0),
            dueno: AtomicU32::new(0),
        })
    }

    /// `None` mientras espera.
    fn resultado(&self) -> Option<u32> {
        Some(self.hecho.load(Ordering::SeqCst)).filter(|v| *v != 0)
    }

    fn avisar(&self, valor: u32) {
        self.hecho.store(valor, Ordering::SeqCst);
        self.timbre.tocar();
    }
}

fn anotar(cubo: &mut Cubo, i: usize, e: Entrada) -> Res<()> {
    cubo.try_reserve(1).map_err(|_| Errno::ENOMEM)?;
    e.quien.cubo.store(i, Ordering::SeqCst);
    if e.clase != Clase::Normal {
        CON_DUENO.fetch_add(1, Ordering::SeqCst);
    }
    cubo.push(e);
    Ok(())
}

fn sacar(cubo: &mut Cubo, i: usize) -> Entrada {
    let e = cubo.remove(i);
    if e.clase != Clase::Normal {
        CON_DUENO.fetch_sub(1, Ordering::SeqCst);
    }
    e
}

/// Deja de esperar. `Some`: ya lo habían despertado.
fn retirar(e: &Arc<Esperador>) -> Option<u32> {
    loop {
        let i = e.cubo.load(Ordering::SeqCst);
        let mut cubo = TABLA_CUBOS[i].tomar();
        if let Some(n) = cubo.iter().position(|x| Arc::ptr_eq(&x.quien, e)) {
            sacar(&mut cubo, n);
            return None;
        }
        if e.cubo.load(Ordering::SeqCst) == i {
            // Lo sacó quien lo despertó, con este cubo tomado.
            return Some(e.resultado().unwrap_or(1));
        }
    }
}

/// Toma dos cubos en orden; si son el mismo, el segundo es `None`.
fn con_dos<R>(a: usize, b: usize, f: impl FnOnce(&mut Cubo, Option<&mut Cubo>) -> R) -> R {
    if a == b {
        return f(&mut TABLA_CUBOS[a].tomar(), None);
    }
    let mut primero = TABLA_CUBOS[a.min(b)].tomar();
    let mut segundo = TABLA_CUBOS[a.max(b)].tomar();
    if a < b { f(&mut primero, Some(&mut segundo)) } else { f(&mut segundo, Some(&mut primero)) }
}

// ---------------------------------------------------------------------------
// Plazos
// ---------------------------------------------------------------------------

/// Un instante absoluto en uno de los dos relojes.
#[derive(Clone, Copy)]
struct Plazo {
    ns: i64,
    pared: bool,
}

impl Plazo {
    fn leer(dir: u64) -> Res<i64> {
        let [s, ns] = usuario::leer::<[i64; 2]>(dir)?;
        if s < 0 || !(0..1_000_000_000).contains(&ns) {
            return Err(Errno::EINVAL);
        }
        Ok(s.saturating_mul(1_000_000_000).saturating_add(ns))
    }

    /// El absoluto en `dir`; 0 = sin plazo.
    fn absoluto(h: &Hilo, dir: u64, pared: bool) -> Res<Option<Plazo>> {
        if dir == 0 {
            return Ok(None);
        }
        let corrido = if pared { 0 } else { super::espacios::desfase(h, false) };
        Ok(Some(Plazo { ns: Plazo::leer(dir)?.saturating_sub(corrido), pared }))
    }

    fn relativo(dir: u64) -> Res<Option<Plazo>> {
        if dir == 0 {
            return Ok(None);
        }
        let ns = Plazo::leer(dir)?.saturating_add(nv::tiempo::monotonico());
        Ok(Some(Plazo { ns, pared: false }))
    }

    /// En el reloj con que se duerme, según la hora de ahora.
    fn instante(self) -> Instante {
        if !self.pared {
            return Instante::desde_ns(self.ns);
        }
        let falta = self.ns.saturating_sub(nv::tiempo::pared());
        Instante::desde_ns(nv::tiempo::monotonico().saturating_add(falta))
    }
}

/// Duerme hasta que despierten a `e`. Un plazo de pared se vuelve a calcular
/// al vencer: pudieron cambiar la hora.
fn dormir(h: &Hilo, e: &Esperador, plazo: Option<Plazo>) -> Res<u32> {
    loop {
        let r = dormir_una(h, e, plazo.map(Plazo::instante));
        let sigue = r == Err(Errno::ETIMEDOUT) && plazo.is_some_and(|p| p.pared && nv::tiempo::pared() < p.ns);
        if !sigue {
            return r;
        }
    }
}

/// Como `espera::esperar`, prestándole la prioridad a quien tiene el candado.
fn dormir_una(h: &Hilo, e: &Esperador, plazo: Option<Instante>) -> Res<u32> {
    loop {
        h.timbre.limpiar();
        if let Some(v) = e.resultado() {
            return Ok(v);
        }
        if h.senal_por_atender() {
            return Err(Errno::REINICIAR);
        }
        if plazo.is_some_and(|p| p.vencido()) {
            return Err(Errno::ETIMEDOUT);
        }
        let dueno = match e.dueno.load(Ordering::SeqCst) {
            0 => None,
            tid => TABLA.hilo(tid as i32).and_then(|o| o.nucleo.tomar().clone()),
        };
        match dueno {
            Some(d) => h.timbre.dormir_por(plazo, &d),
            None => h.timbre.dormir(plazo),
        }
    }
}

// ---------------------------------------------------------------------------
// Esperar y despertar
// ---------------------------------------------------------------------------

fn esperar(h: &Hilo, dir: u64, privada: bool, valor: u32, mascara: u32, plazo: Option<Plazo>) -> Res<()> {
    if mascara == 0 {
        return Err(Errno::EINVAL);
    }
    let clave = h.memoria().clave_futex(dir, privada)?;
    // Primero sin el cubo: así una página que falta se trae sin tenerlo.
    if leer32(dir)? != valor {
        return Err(Errno::EAGAIN);
    }
    let e = Esperador::nuevo(h);
    let i = cubo_de(&clave);
    {
        let mut cubo = TABLA_CUBOS[i].tomar();
        if leer32(dir)? != valor {
            return Err(Errno::EAGAIN);
        }
        anotar(&mut cubo, i, Entrada { clave, mascara, clase: Clase::Normal, indice: 0, quien: e.clone() })?;
    }
    match dormir(h, &e, plazo) {
        Ok(_) => Ok(()),
        Err(error) => match retirar(&e) {
            Some(_) => Ok(()),
            None => Err(error),
        },
    }
}

/// `FUTEX_WAIT`: el plazo es relativo, así que repetirla lleva el instante.
fn esperar_relativo(h: &Hilo, dir: u64, privada: bool, valor: u32, plazo: Option<Plazo>) -> Res {
    match esperar(h, dir, privada, valor, TODOS_LOS_BITS, plazo) {
        Ok(()) => Ok(0),
        Err(Errno::REINICIAR) if plazo.is_some() => {
            *h.reinicio.tomar() = Some(Box::new(move |h: &Hilo| esperar_relativo(h, dir, privada, valor, plazo)));
            Err(Errno::REINICIAR_BLOQUE)
        }
        Err(e) => Err(e),
    }
}

/// Despierta hasta `cuantos` de los que esperan `clave` con algún bit de `mascara`.
fn despertar_en(cubo: &mut Cubo, clave: &ClaveFutex, cuantos: u32, mascara: u32) -> Res<u32> {
    let mut n = 0;
    let mut i = 0;
    while i < cubo.len() && n < cuantos {
        let e = &cubo[i];
        if e.clave != *clave || e.mascara & mascara == 0 {
            i += 1;
            continue;
        }
        if e.clase != Clase::Normal {
            return Err(Errno::EINVAL);
        }
        let e = sacar(cubo, i);
        e.quien.avisar(e.indice + 1);
        n += 1;
    }
    Ok(n)
}

fn despertar_clave(clave: &ClaveFutex, cuantos: u32, mascara: u32) -> Res<u32> {
    despertar_en(&mut TABLA_CUBOS[cubo_de(clave)].tomar(), clave, cuantos, mascara)
}

/// Despierta hasta `cuantos` hilos dormidos en esa palabra del programa
/// (`CLONE_CHILD_CLEARTID`, candados robustos).
pub fn despertar(h: &Hilo, direccion: u64, cuantos: u32) -> Res {
    let clave = h.memoria().clave_futex(direccion, false)?;
    despertar_clave(&clave, cuantos, TODOS_LOS_BITS).map(i64::from)
}

/// Lo que piden los números viejos: con 0 o menos despiertan a uno.
fn al_menos_uno(n: u32) -> u32 {
    (n as i32).max(1) as u32
}

/// `FUTEX_WAKE_OP`: cambia la segunda palabra, despierta en la primera y, si lo
/// que había en la segunda cumple, también ahí.
fn despertar_y_operar(h: &Hilo, a: &Args, privada: bool) -> Res {
    let [dir1, _, n1, n2, dir2, op] = *a;
    let op = op as u32;
    let m = h.memoria();
    let (c1, c2) = (m.clave_futex(dir1, privada)?, m.clave_futex(dir2, privada)?);
    // Los dos argumentos son de 12 bits con signo.
    let mut dato = (op << 8) as i32 >> 20;
    let comparar = (op << 20) as i32 >> 20;
    if op >> 28 & 8 != 0 {
        dato = 1i32.wrapping_shl(dato as u32 & 31);
    }
    let dato = dato as u32;
    if op >> 28 & 7 > 4 || op >> 24 & 15 > 5 {
        return Err(Errno::ENOSYS);
    }
    // Que la página esté, sin ningún cubo tomado.
    leer32(dir2)?;
    con_dos(cubo_de(&c1), cubo_de(&c2), |uno, dos| {
        let habia = actualizar32(dir2, |v| {
            Some(match op >> 28 & 7 {
                0 => dato,
                1 => v.wrapping_add(dato),
                2 => v | dato,
                3 => v & !dato,
                _ => v ^ dato,
            })
        })? as i32;
        let cumple = match op >> 24 & 15 {
            0 => habia == comparar,
            1 => habia != comparar,
            2 => habia < comparar,
            3 => habia <= comparar,
            4 => habia > comparar,
            _ => habia >= comparar,
        };
        let mut n = despertar_en(uno, &c1, al_menos_uno(n1 as u32), TODOS_LOS_BITS)?;
        if cumple {
            n += despertar_en(dos.unwrap_or(uno), &c2, al_menos_uno(n2 as u32), TODOS_LOS_BITS)?;
        }
        Ok(i64::from(n))
    })
}

/// Una palabra y si es solo de este programa.
#[derive(Clone, Copy)]
struct Palabra {
    dir: u64,
    privada: bool,
}

/// `REQUEUE` y `CMP_REQUEUE`: despierta a `despertar` y pasa a `mover` a la otra.
fn mover(h: &Hilo, de: Palabra, a: Palabra, despertar: u32, mover: u32, valor: Option<u32>) -> Res {
    if (despertar as i32) < 0 || (mover as i32) < 0 {
        return Err(Errno::EINVAL);
    }
    let m = h.memoria();
    let (c1, c2) = (m.clave_futex(de.dir, de.privada)?, m.clave_futex(a.dir, a.privada)?);
    if valor.is_some() {
        leer32(de.dir)?;
    }
    let (i1, i2) = (cubo_de(&c1), cubo_de(&c2));
    con_dos(i1, i2, |uno, dos| {
        if let Some(v) = valor
            && leer32(de.dir)? != v
        {
            return Err(Errno::EAGAIN);
        }
        let mut n = despertar_en(uno, &c1, despertar, TODOS_LOS_BITS)?;
        if c1 == c2 {
            // Moverlos a donde están solo los cuenta.
            let quedan = uno.iter().filter(|e| e.clave == c1).count() as u32;
            return Ok(i64::from(n + quedan.min(mover)));
        }
        let mut pasados = 0;
        match dos {
            None => {
                for e in uno.iter_mut().filter(|e| e.clave == c1).take(mover as usize) {
                    e.clave = c2;
                    pasados += 1;
                }
            }
            Some(dos) => {
                let mut i = 0;
                while i < uno.len() && pasados < mover {
                    if uno[i].clave != c1 {
                        i += 1;
                        continue;
                    }
                    if uno[i].clase != Clase::Normal {
                        return Err(Errno::EINVAL);
                    }
                    dos.try_reserve(1).map_err(|_| Errno::ENOMEM)?;
                    let mut e = sacar(uno, i);
                    e.clave = c2;
                    anotar(dos, i2, e)?;
                    pasados += 1;
                }
            }
        }
        n += pasados;
        Ok(i64::from(n))
    })
}

// ---------------------------------------------------------------------------
// Candados con dueño (herencia de prioridad)
// ---------------------------------------------------------------------------

/// Pone la palabra del candado a nombre de `tid`.
fn palabra_de(tid: i32, quedan: bool, murio: bool) -> u32 {
    tid as u32 & DUENO | if quedan { HAY_ESPERANDO } else { 0 } | if murio { DUENO_MURIO } else { 0 }
}

fn esperan_candado(cubo: &Cubo, clave: &ClaveFutex) -> bool {
    cubo.iter().any(|e| e.clase == Clase::Candado && e.clave == *clave)
}

/// Los que siguen esperando el candado dependen ahora de `tid`.
fn cambiar_dueno(cubo: &Cubo, clave: &ClaveFutex, tid: i32) {
    for e in cubo.iter().filter(|e| e.clase == Clase::Candado && e.clave == *clave) {
        e.quien.dueno.store(tid as u32, Ordering::SeqCst);
        // Para que le preste la prioridad al nuevo.
        e.quien.timbre.tocar();
    }
}

/// Con el cubo tomado: lo toma para `tid` si está libre (`Ok(None)`), o deja
/// puesto que alguien espera y dice quién lo tiene, con su número de la
/// distribución. `h` llama y ve los números como `tid`.
fn intentar(h: &Hilo, cubo: &Cubo, clave: &ClaveFutex, dir: u64, tid: i32) -> Res<Option<u32>> {
    let esperan = esperan_candado(cubo, clave);
    loop {
        let v = leer32(dir)?;
        let dueno = v & DUENO;
        if dueno == tid as u32 {
            return Err(Errno::EDEADLK);
        }
        // Libre, y nadie en la fila que vaya antes.
        if dueno == 0 && !esperan {
            if cambiar32(dir, v, palabra_de(tid, false, v & DUENO_MURIO != 0))? == v {
                return Ok(None);
            }
            continue;
        }
        let quien = h.proceso.global(dueno as i32).filter(|_| dueno != 0);
        if dueno != 0 && !esperan && quien.and_then(|n| TABLA.hilo(n)).is_none() {
            // El dueño terminó: si era robusto, acaba de dejarlo dicho en la
            // palabra; si no cambió, nadie lo va a soltar.
            if leer32(dir)? == v {
                return Err(Errno::ESRCH);
            }
            continue;
        }
        if v & HAY_ESPERANDO != 0 || cambiar32(dir, v, v | HAY_ESPERANDO)? == v {
            return Ok(Some(quien.unwrap_or(0) as u32));
        }
    }
}

/// El dueño del candado de `e` murió: lo toma, o se lo deja al siguiente si
/// este también se va.
fn heredar(e: &Esperador, clave: &ClaveFutex, dir: u64) -> Res<()> {
    let cubo = TABLA_CUBOS[cubo_de(clave)].tomar();
    let quedan = esperan_candado(&cubo, clave);
    actualizar32(dir, |_| Some(palabra_de(e.visto, quedan, true)))?;
    cambiar_dueno(&cubo, clave, e.tid);
    Ok(())
}

/// Acaba la espera de un candado: `Ok` si quedó a nombre del hilo.
fn terminar_candado(h: &Hilo, e: &Arc<Esperador>, clave: &ClaveFutex, dir: u64, plazo: Option<Plazo>) -> Res<()> {
    let visto = match dormir(h, e, plazo) {
        Ok(v) => v,
        Err(error) => retirar(e).ok_or(error)?,
    };
    if visto == HEREDA { heredar(e, clave, dir) } else { Ok(()) }
}

fn tomar_candado(h: &Hilo, dir: u64, privada: bool, plazo: Option<Plazo>, solo_intentar: bool) -> Res {
    let clave = h.memoria().clave_futex(dir, privada)?;
    leer32(dir)?;
    let i = cubo_de(&clave);
    let e = {
        let mut cubo = TABLA_CUBOS[i].tomar();
        if solo_intentar {
            let v = leer32(dir)?;
            if v & DUENO != 0 && v & DUENO != h.tid_visto as u32 || esperan_candado(&cubo, &clave) {
                return Err(Errno::EAGAIN);
            }
        }
        let Some(dueno) = intentar(h, &cubo, &clave, dir, h.tid_visto)? else {
            return Ok(0);
        };
        let e = Esperador::nuevo(h);
        e.dueno.store(dueno, Ordering::SeqCst);
        anotar(&mut cubo, i, Entrada { clave, mascara: TODOS_LOS_BITS, clase: Clase::Candado, indice: 0, quien: e.clone() })?;
        e
    };
    match terminar_candado(h, &e, &clave, dir, plazo) {
        Ok(()) => Ok(0),
        // El plazo es absoluto: repetirla es esperar lo que falta.
        Err(Errno::REINICIAR) => Err(Errno::REINICIAR_SIEMPRE),
        Err(error) => Err(error),
    }
}

/// Lo suelta y, si alguien espera, se lo entrega al primero.
fn soltar_candado(h: &Hilo, dir: u64, privada: bool) -> Res {
    if leer32(dir)? & DUENO != h.tid_visto as u32 {
        return Err(Errno::EPERM);
    }
    let clave = h.memoria().clave_futex(dir, privada)?;
    let mut cubo = TABLA_CUBOS[cubo_de(&clave)].tomar();
    let primero = cubo.iter().position(|e| e.clase == Clase::Candado && e.clave == clave);
    let siguiente = primero.map(|i| cubo[i].quien.clone());
    let quedan = cubo.iter().filter(|e| e.clase == Clase::Candado && e.clave == clave).count() > 1;
    let nueva = siguiente.as_ref().map_or(0, |q| palabra_de(q.visto, quedan, false));
    let habia = actualizar32(dir, |v| (v & DUENO == h.tid_visto as u32).then_some(nueva))?;
    if habia & DUENO != h.tid_visto as u32 {
        return Err(Errno::EPERM);
    }
    if let (Some(i), Some(q)) = (primero, siguiente) {
        let e = sacar(&mut cubo, i);
        cambiar_dueno(&cubo, &clave, q.tid);
        e.quien.avisar(1);
    }
    Ok(0)
}

/// `WAIT_REQUEUE_PI`: espera en `dir` a que la pasen al candado de `candado`.
fn esperar_y_tomar(h: &Hilo, dir: u64, candado: u64, privada: bool, valor: u32, plazo: Option<Plazo>) -> Res {
    if dir == candado {
        return Err(Errno::EINVAL);
    }
    let m = h.memoria();
    let (clave, destino) = (m.clave_futex(dir, privada)?, m.clave_futex(candado, privada)?);
    leer32(candado)?;
    if leer32(dir)? != valor {
        return Err(Errno::EAGAIN);
    }
    let e = Esperador::nuevo(h);
    let i = cubo_de(&clave);
    {
        let mut cubo = TABLA_CUBOS[i].tomar();
        if leer32(dir)? != valor {
            return Err(Errno::EAGAIN);
        }
        let clase = Clase::Pasara(destino, candado);
        anotar(&mut cubo, i, Entrada { clave, mascara: TODOS_LOS_BITS, clase, indice: 0, quien: e.clone() })?;
    }
    match terminar_candado(h, &e, &destino, candado, plazo) {
        Ok(()) => Ok(0),
        // Ya pasada al candado, repetirla esperaría otra vez la condición.
        Err(Errno::REINICIAR) if e.dueno.load(Ordering::SeqCst) != 0 => Err(Errno::EAGAIN),
        Err(Errno::REINICIAR) => Err(Errno::REINICIAR_SIEMPRE),
        Err(error) => Err(error),
    }
}

/// `CMP_REQUEUE_PI`: el primero toma el candado si está libre; los demás
/// (hasta `pasar`) quedan esperándolo.
fn mover_a_candado(h: &Hilo, dir: u64, candado: u64, privada: bool, despertar: u32, pasar: u32, valor: u32) -> Res {
    if despertar != 1 || (pasar as i32) < 0 || dir == candado {
        return Err(Errno::EINVAL);
    }
    let m = h.memoria();
    let (c1, c2) = (m.clave_futex(dir, privada)?, m.clave_futex(candado, privada)?);
    leer32(dir)?;
    leer32(candado)?;
    let i2 = cubo_de(&c2);
    con_dos(cubo_de(&c1), i2, |uno, mut dos| {
        if leer32(dir)? != valor {
            return Err(Errno::EAGAIN);
        }
        let mut n = 0u32;
        let mut i = 0;
        while i < uno.len() && n < pasar.saturating_add(1) {
            if uno[i].clave != c1 {
                i += 1;
                continue;
            }
            // Todos tienen que haber dicho que iban a este candado.
            if !matches!(uno[i].clase, Clase::Pasara(c, _) if c == c2) {
                return Err(Errno::EINVAL);
            }
            let tid = uno[i].quien.visto;
            let dueno = intentar(h, dos.as_deref().unwrap_or(uno), &c2, candado, tid)?;
            let mut e = sacar(uno, i);
            n += 1;
            let Some(dueno) = dueno else {
                e.quien.avisar(1);
                continue;
            };
            e.clave = c2;
            e.clase = Clase::Candado;
            e.quien.dueno.store(dueno, Ordering::SeqCst);
            match dos.as_deref_mut() {
                Some(dos) => anotar(dos, i2, e)?,
                None => {
                    CON_DUENO.fetch_add(1, Ordering::SeqCst);
                    uno.insert(i, e);
                    i += 1;
                }
            }
        }
        Ok(i64::from(n))
    })
}

/// El hilo `tid` terminó: el primero de cada candado que tenía lo hereda.
fn soltar_los_de(tid: i32) {
    if CON_DUENO.load(Ordering::SeqCst) == 0 {
        return;
    }
    for cubo in &TABLA_CUBOS {
        let mut cubo = cubo.tomar();
        let mut vistas: Vec<ClaveFutex> = Vec::new();
        let mut i = 0;
        while i < cubo.len() {
            let e = &cubo[i];
            let suyo = e.clase == Clase::Candado && e.quien.dueno.load(Ordering::SeqCst) == tid as u32;
            if !suyo || vistas.contains(&e.clave) {
                i += 1;
                continue;
            }
            vistas.push(e.clave);
            let e = sacar(&mut cubo, i);
            // La palabra la escribe él, que la tiene en su memoria.
            e.quien.avisar(HEREDA);
        }
    }
}

// ---------------------------------------------------------------------------
// Varias a la vez y las llamadas nuevas
// ---------------------------------------------------------------------------

/// `struct futex_waitv`, y sus banderas.
const TAMANO_32: u32 = 2;
const ES_PRIVADA: u32 = 128;

fn banderas_nuevas(b: u32) -> Res<bool> {
    if b & !(3 | ES_PRIVADA) != 0 || b & 3 != TAMANO_32 { Err(Errno::EINVAL) } else { Ok(b & ES_PRIVADA != 0) }
}

/// `CLOCK_REALTIME` o `CLOCK_MONOTONIC`, si hay plazo.
fn plazo_nuevo(h: &Hilo, dir: u64, reloj: u64) -> Res<Option<Plazo>> {
    if dir != 0 && reloj as u32 > 1 {
        return Err(Errno::EINVAL);
    }
    Plazo::absoluto(h, dir, reloj as u32 == 0)
}

fn leer_varias(dir: u64, n: usize) -> Res<Vec<(u32, Palabra)>> {
    let mut v = Vec::with_capacity(n);
    for [valor, dir, resto] in usuario::leer_lista::<[u64; 3]>(dir, n)? {
        if resto >> 32 != 0 {
            return Err(Errno::EINVAL);
        }
        v.push((valor as u32, Palabra { dir, privada: banderas_nuevas(resto as u32)? }));
    }
    Ok(v)
}

fn esperar_varias(h: &Hilo, a: &Args) -> Res {
    let [dir, n, banderas, plazo, reloj, _] = *a;
    if banderas != 0 || n == 0 || n > 128 || dir == 0 {
        return Err(Errno::EINVAL);
    }
    let plazo = plazo_nuevo(h, plazo, reloj)?;
    let palabras = leer_varias(dir, n as usize)?;
    let m = h.memoria();
    // Una espera por palabra: cada una está en su cubo.
    let mut puestas: Vec<Arc<Esperador>> = Vec::with_capacity(palabras.len());
    let anotadas = (|| {
        for (n, (valor, p)) in palabras.iter().enumerate() {
            let clave = m.clave_futex(p.dir, p.privada)?;
            leer32(p.dir)?;
            let i = cubo_de(&clave);
            let mut cubo = TABLA_CUBOS[i].tomar();
            if leer32(p.dir)? != *valor {
                return Err(Errno::EAGAIN);
            }
            let quien = Esperador::nuevo(h);
            let e = Entrada { clave, mascara: TODOS_LOS_BITS, clase: Clase::Normal, indice: n as u32, quien: quien.clone() };
            anotar(&mut cubo, i, e)?;
            puestas.push(quien);
        }
        Ok(())
    })();
    let r = anotadas.and_then(|()| loop {
        let cual = || puestas.iter().find_map(|e| e.resultado()).map(Ok);
        let r = crate::espera::esperar(h, &[], plazo.map(Plazo::instante), cual);
        if r == Err(Errno::ETIMEDOUT) && plazo.is_some_and(|p| p.pared && nv::tiempo::pared() < p.ns) {
            continue;
        }
        break r;
    });
    // Quien despertó a cualquiera antes de retirarlas cuenta como despertada.
    let mut despierta = None;
    for e in &puestas {
        let v = retirar(e);
        despierta = despierta.or(v);
    }
    match despierta {
        Some(v) => Ok(i64::from(v - 1)),
        None => r.map(|v| i64::from(v - 1)),
    }
}

/// `futex_waitv`, `futex_wake`, `futex_wait` y `futex_requeue`.
pub fn atender_nuevas(h: &Hilo, n: u64, a: &Args) -> Res {
    let mascara = |m: u64| u32::try_from(m).ok().filter(|m| *m != 0).ok_or(Errno::EINVAL);
    match n {
        449 => esperar_varias(h, a),
        454 => {
            let privada = banderas_nuevas(a[3] as u32)?;
            let m = mascara(a[1])?;
            let clave = h.memoria().clave_futex(a[0], privada)?;
            let cuantos = (a[2] as i32).max(0) as u32;
            despertar_clave(&clave, cuantos, m).map(i64::from)
        }
        455 => {
            let privada = banderas_nuevas(a[3] as u32)?;
            let m = mascara(a[2])?;
            let valor = u32::try_from(a[1]).map_err(|_| Errno::EINVAL)?;
            let plazo = plazo_nuevo(h, a[4], a[5])?;
            esperar(h, a[0], privada, valor, m, plazo).map(|()| 0).map_err(|e| sin_manejador(e, plazo))
        }
        456 => {
            if a[1] != 0 || a[0] == 0 {
                return Err(Errno::EINVAL);
            }
            match leer_varias(a[0], 2)?[..] {
                [(valor, de), (_, a_cual)] => mover(h, de, a_cual, a[2] as u32, a[3] as u32, Some(valor)),
                _ => Err(Errno::EINVAL),
            }
        }
        _ => Err(Errno::ENOSYS),
    }
}

/// Con plazo absoluto, cortada por una señal sin manejador se repite tal cual.
fn sin_manejador(e: Errno, plazo: Option<Plazo>) -> Errno {
    if e == Errno::REINICIAR && plazo.is_some() { Errno::REINICIAR_SIN_MANEJADOR } else { e }
}

/// `futex(dir, op, valor, plazo o valor2, dir2, valor3)`.
pub fn atender(h: &Hilo, a: &Args) -> Res {
    let [dir, op, valor, cuarto, dir2, valor3] = *a;
    let (op, valor, valor3) = (op as u32, valor as u32, valor3 as u32);
    let privada = op & 128 != 0;
    let pared = op & 256 != 0;
    let orden = op & !(128 | 256);
    if pared && !matches!(orden, 9 | 11 | 13) {
        return Err(Errno::ENOSYS);
    }
    let palabra = |dir| Palabra { dir, privada };
    match orden {
        0 => esperar_relativo(h, dir, privada, valor, Plazo::relativo(cuarto)?),
        9 => {
            let plazo = Plazo::absoluto(h, cuarto, pared)?;
            esperar(h, dir, privada, valor, valor3, plazo).map(|()| 0).map_err(|e| sin_manejador(e, plazo))
        }
        1 | 10 => {
            let mascara = if orden == 1 { TODOS_LOS_BITS } else { valor3 };
            if mascara == 0 {
                return Err(Errno::EINVAL);
            }
            let clave = h.memoria().clave_futex(dir, privada)?;
            despertar_clave(&clave, al_menos_uno(valor), mascara).map(i64::from)
        }
        3 => mover(h, palabra(dir), palabra(dir2), valor, cuarto as u32, None),
        4 => mover(h, palabra(dir), palabra(dir2), valor, cuarto as u32, Some(valor3)),
        5 => despertar_y_operar(h, a, privada),
        // El plazo de LOCK_PI es siempre de pared.
        6 => tomar_candado(h, dir, privada, Plazo::absoluto(h, cuarto, true)?, false),
        13 => tomar_candado(h, dir, privada, Plazo::absoluto(h, cuarto, pared)?, false),
        8 => tomar_candado(h, dir, privada, None, true),
        7 => soltar_candado(h, dir, privada),
        11 => esperar_y_tomar(h, dir, dir2, privada, valor, Plazo::absoluto(h, cuarto, pared)?),
        12 => mover_a_candado(h, dir, dir2, privada, valor, cuarto as u32, valor3),
        _ => Err(Errno::ENOSYS),
    }
}

// ---------------------------------------------------------------------------
// Al terminar un hilo
// ---------------------------------------------------------------------------

/// Candados que se miran de una lista robusta, que puede ser un círculo.
const MAXIMO_ROBUSTOS: u32 = 2048;

/// Un candado robusto que quedó tomado: se marca y se despierta a uno.
fn abandonar(h: &Hilo, dir: u64, con_dueno: bool, pendiente: bool) -> Res<()> {
    let v = leer32(dir)?;
    if pendiente && !con_dueno && v == 0 {
        // Lo soltó y murió antes de despertar a nadie.
        return despertar(h, dir, 1).map(|_| ());
    }
    let mio = |v: u32| v & DUENO == h.tid_visto as u32;
    let habia = actualizar32(dir, |v| mio(v).then_some(v & HAY_ESPERANDO | DUENO_MURIO))?;
    if mio(habia) && !con_dueno && habia & HAY_ESPERANDO != 0 {
        despertar(h, dir, 1)?;
    }
    Ok(())
}

fn soltar_robustos(h: &Hilo, cabeza: u64) -> Res<()> {
    let [primero, desplazamiento, pendiente] = usuario::leer::<[u64; 3]>(cabeza)?;
    let palabra = |e: u64| (e & !1).wrapping_add(desplazamiento);
    let mut e = primero;
    for _ in 0..MAXIMO_ROBUSTOS {
        if e & !1 == cabeza {
            break;
        }
        // Se lee antes: al despertar a otro, el candado puede dejar de existir.
        let siguiente = usuario::leer::<u64>(e & !1);
        if e & !1 != pendiente & !1 {
            abandonar(h, palabra(e), e & 1 != 0, false)?;
        }
        e = siguiente?;
    }
    if pendiente & !1 != 0 {
        abandonar(h, palabra(pendiente), pendiente & 1 != 0, true)?;
    }
    Ok(())
}

/// El hilo deja su memoria (termina o hace `exec`): suelta lo que tenía.
pub fn al_soltar_memoria(h: &Hilo) {
    let cabeza = h.lista_robusta.swap(0, Ordering::SeqCst);
    if cabeza != 0 {
        // La lista es del programa: si está rota, llega hasta donde se puede.
        let _ = soltar_robustos(h, cabeza);
    }
    let tid = h.limpiar_tid.swap(0, Ordering::SeqCst);
    if tid != 0 && usuario::escribir(tid, &0i32).is_ok() {
        // Sin nadie esperándolo no hay nada que hacer.
        let _ = despertar(h, tid, 1);
    }
    soltar_los_de(h.tid);
}
