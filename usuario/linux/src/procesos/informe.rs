//! En qué está cada proceso de una terminal, para cuando un programa no
//! responde: se pide con `Ctrl+T` en la terminal donde corre (D-035).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use biblioteca as nv;
use nv::sinc::Mutex;

use crate::archivo::Abierto;
use crate::hilo::Hilo;
use crate::proceso::{Proceso, Situacion, TABLA};

/// `DatosHilo::en` cuando no hay una llamada en curso.
pub const EN_EL_PROGRAMA: i64 = -1;
pub const TRAYENDO_MEMORIA: i64 = -2;

/// Llamadas que un programa pidió y no existen, por proceso.
static FALTAS: Mutex<BTreeSet<(i32, i64)>> = Mutex::new(BTreeSet::new());
const MAXIMO_FALTAS: usize = 1024;
/// Las que nunca esperan y los programas piden sin parar: sched_yield, getpid,
/// gettimeofday, getuid, getgid, geteuid, getegid, getppid, gettid, time,
/// clock_gettime, clock_getres y getcpu. No leen la hora al empezar: sin un TSC
/// confiable es otra entrada al núcleo, tan cara como la propia llamada.
const INMEDIATAS: [i64; 13] = [24, 39, 96, 102, 104, 107, 108, 110, 186, 201, 228, 229, 309];
/// `DatosHilo::desde` de lo que acaba de empezar.
const RECIEN: u64 = 0;
/// Descriptores que se nombran de una espera.
const MAXIMO_ESPERADOS: usize = 12;

/// `h` empieza algo: una llamada o una de las constantes de arriba.
pub fn empezar(h: &Hilo, en: i64, argumentos: [u64; 2]) {
    let d = &h.datos;
    d.argumentos[0].store(argumentos[0], Ordering::Relaxed);
    d.argumentos[1].store(argumentos[1], Ordering::Relaxed);
    let desde = if INMEDIATAS.contains(&en) { RECIEN } else { nv::tiempo::monotonico() as u64 };
    d.desde.store(desde, Ordering::Relaxed);
    d.en.store(en, Ordering::Release);
}

pub fn acabar(h: &Hilo) {
    h.datos.en.store(EN_EL_PROGRAMA, Ordering::Release);
}

/// La llamada `n` no existe.
pub fn falta(h: &Hilo, n: i64) {
    let mut f = FALTAS.tomar();
    if f.len() < MAXIMO_FALTAS {
        f.insert((h.proceso.pid, n));
    }
}

/// El proceso ya no está: su número puede ser de otro.
pub fn olvidar(pid: i32) {
    FALTAS.tomar().retain(|x| x.0 != pid);
}

fn nombre(en: i64) -> String {
    String::from(match en {
        EN_EL_PROGRAMA => "corriendo",
        TRAYENDO_MEMORIA => "trayendo memoria",
        0 => "read",
        1 => "write",
        7 => "poll",
        16 => "ioctl",
        17 => "pread64",
        20 => "writev",
        23 => "select",
        35 => "nanosleep",
        42 => "connect",
        43 => "accept",
        44 => "sendto",
        45 => "recvfrom",
        46 => "sendmsg",
        47 => "recvmsg",
        56 => "clone",
        57 => "fork",
        58 => "vfork",
        59 => "execve",
        61 => "wait4",
        72 => "fcntl",
        73 => "flock",
        74 => "fsync",
        75 => "fdatasync",
        128 => "rt_sigtimedwait",
        130 => "rt_sigsuspend",
        202 => "futex",
        230 => "clock_nanosleep",
        232 => "epoll_wait",
        247 => "waitid",
        257 => "openat",
        270 => "pselect6",
        271 => "ppoll",
        281 => "epoll_pwait",
        288 => "accept4",
        435 => "clone3",
        441 => "epoll_pwait2",
        449 => "futex_waitv",
        n => return format!("llamada {}", n),
    })
}

fn nombrar(a: &Abierto) -> String {
    if let Some(s) = crate::red::describir(a) {
        return s;
    }
    match a.lugar() {
        Some(l) => String::from_utf8_lossy(&l.ruta).into_owned(),
        None => a.archivo.nombre(),
    }
}

/// Los descriptores de que depende lo que `h` espera.
fn esperados(h: &Hilo, en: i64, [a, b]: [u64; 2]) -> Vec<String> {
    let descriptores = h.descriptores();
    let uno = |fd: i32| match descriptores.obtener(fd) {
        Ok(x) => format!("{} {}", fd, nombrar(&x)),
        Err(_) => format!("{} cerrado", fd),
    };
    match en {
        0 | 1 | 16 | 17 | 20 | 42..=47 | 72..=75 | 232 | 281 | 288 | 441 => alloc::vec![uno(a as i32)],
        7 | 271 => {
            let cuantos = (b as usize).min(MAXIMO_ESPERADOS);
            let mut crudo = alloc::vec![0u8; cuantos * 8];
            let leidos = h.memoria().leer_ajena(a, &mut crudo);
            crudo[..leidos]
                .chunks_exact(8)
                .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .filter(|fd| *fd >= 0)
                .map(uno)
                .collect()
        }
        _ => Vec::new(),
    }
}

fn de_proceso(p: &Arc<Proceso>, t: &mut String) {
    let titulo = p.hilo_principal().map(|h| h.nombre.tomar().clone()).unwrap_or_default();
    t.push_str(&format!("[{}] {}", p.pid, titulo));
    match *p.situacion.tomar() {
        Situacion::Zombi(_) => {
            t.push_str(": terminó y su padre no lo ha recogido\n");
            return;
        }
        Situacion::Parado(s) => t.push_str(&format!(" (parado por la señal {})", s)),
        Situacion::Vivo => {}
    }
    let ahora = nv::tiempo::monotonico() as u64;
    let mut otros: BTreeMap<String, u32> = BTreeMap::new();
    for h in p.hilos() {
        let d = &h.datos;
        let en = d.en.load(Ordering::Acquire);
        if h.tid != p.pid {
            *otros.entry(nombre(en)).or_default() += 1;
            continue;
        }
        t.push_str(&format!(": {}", nombre(en)));
        if en != EN_EL_PROGRAMA {
            let desde = match d.desde.load(Ordering::Relaxed) {
                RECIEN => ahora,
                desde => desde,
            };
            let decimas = ahora.saturating_sub(desde) / 100_000_000;
            t.push_str(&format!(" desde hace {}.{} s", decimas / 10, decimas % 10));
            let argumentos = [d.argumentos[0].load(Ordering::Relaxed), d.argumentos[1].load(Ordering::Relaxed)];
            for x in esperados(&h, en, argumentos) {
                t.push_str(&format!("\n    {}", x));
            }
        }
    }
    t.push('\n');
    if !otros.is_empty() {
        let lista: Vec<String> = otros.iter().map(|(n, c)| format!("{} {}", c, n)).collect();
        t.push_str(&format!("    otros hilos: {}\n", lista.join(", ")));
    }
    if let Some(v) = crate::pantalla::vista(p.pid) {
        t.push_str(&format!(
            "    pantalla: conectado, {} superficies, {} ventanas pedidas, {} abiertas\n",
            v.superficies, v.pedidas, v.abiertas
        ));
    }
    let faltas: Vec<String> = FALTAS.tomar().iter().filter(|x| x.0 == p.pid).map(|x| format!("{}", x.1)).collect();
    if !faltas.is_empty() {
        t.push_str(&format!("    llamadas que pidió y no existen: {}\n", faltas.join(", ")));
    }
}

/// Todos los procesos de la sesión `sesion`.
pub fn de_la_sesion(sesion: i32) -> String {
    let mut t = String::new();
    for p in TABLA.de_la_sesion(sesion) {
        de_proceso(&p, &mut t);
    }
    t
}
