//! Tuberías, `epoll`, `poll`, `eventfd`, `timerfd`, `signalfd`, `pidfd`,
//! `inotify`, AIO y la comunicación entre procesos de System V y de POSIX.
//!
//! Declaración: `docs/declaraciones/linux-eventos.md`.

use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::memoria::EspacioLinux;
use crate::proceso::Proceso;

mod aio;
pub mod avisos_archivos;
pub mod base;
mod colas_posix;
mod contadores;
mod epoll;
mod ipc;
mod memoria_compartida;
mod mensajes;
mod pidfds;
mod semaforos;
mod sondeo;
mod tubos;

pub use ipc::{Espacio as EspacioIpc, proc_sysvipc};
pub use pidfds::{pidfd, proceso_de};
pub use tubos::{abrir_fifo, reabrir_tubo};

pub fn atender(h: &Hilo, n: u64, a: &Args) -> Res {
    match n {
        7 => sondeo::poll(h, a[0], a[1], a[2] as i32),
        23 => sondeo::select(h, a[0] as i32, [a[1], a[2], a[3]], a[4]),
        270 => sondeo::pselect6(h, a[0] as i32, [a[1], a[2], a[3]], a[4], a[5]),
        271 => sondeo::ppoll(h, a[0], a[1], a[2], a[3], a[4]),

        22 => tubos::pipe(h, a[0], 0),
        293 => tubos::pipe(h, a[0], a[1] as u32),
        275 => tubos::splice(h, a[0] as i32, a[1], a[2] as i32, a[3], a[4], a[5] as u32),
        276 => tubos::tee(h, a[0] as i32, a[1] as i32, a[2], a[3] as u32),
        278 => tubos::vmsplice(h, a[0] as i32, a[1], a[2], a[3] as u32),

        213 => epoll::crear_viejo(h, a[0] as i32),
        291 => epoll::crear(h, a[0] as u32),
        233 => epoll::controlar(h, a[0] as i32, a[1] as i32, a[2] as i32, a[3]),
        232 => epoll::esperar_ms(h, a[0] as i32, a[1], a[2] as i32, a[3] as i32, 0, 0),
        281 => epoll::esperar_ms(h, a[0] as i32, a[1], a[2] as i32, a[3] as i32, a[4], a[5]),
        441 => epoll::esperar_ts(h, a[0] as i32, a[1], a[2] as i32, a[3], a[4], a[5]),

        284 => contadores::eventfd(h, a[0] as u32, 0),
        290 => contadores::eventfd(h, a[0] as u32, a[1] as u32),
        283 => contadores::timerfd_create(h, a[0] as i32, a[1] as u32),
        286 => contadores::timerfd_settime(h, a[0] as i32, a[1] as u32, a[2], a[3]),
        287 => contadores::timerfd_gettime(h, a[0] as i32, a[1]),
        282 => contadores::signalfd(h, a[0] as i32, a[1], a[2], 0),
        289 => contadores::signalfd(h, a[0] as i32, a[1], a[2], a[3] as u32),

        434 => pidfds::abrir(h, a[0] as i32, a[1] as u32),
        438 => pidfds::getfd(h, a[0] as i32, a[1] as i32, a[2] as u32),

        253 => avisos_archivos::iniciar(h, 0),
        294 => avisos_archivos::iniciar(h, a[0] as u32),
        254 => avisos_archivos::vigilar(h, a[0] as i32, a[1], a[2] as u32),
        255 => avisos_archivos::quitar(h, a[0] as i32, a[1] as i32),
        // fanotify vigila el sistema entero: es del administrador de la máquina.
        300 | 301 => Err(Errno::EPERM),
        319 => base::memfd_create(h, a[0], a[1] as u32),

        206 => aio::io_setup(h, a[0] as u32, a[1]),
        207 => aio::io_destroy(h, a[0]),
        208 => aio::io_getevents(h, a[0], a[1] as i64, a[2] as i64, a[3], a[4], 0),
        209 => aio::io_submit(h, a[0], a[1] as i64, a[2]),
        210 => aio::io_cancel(h, a[0], a[1], a[2]),
        333 => aio::io_getevents(h, a[0], a[1] as i64, a[2] as i64, a[3], a[4], a[5]),

        29 => memoria_compartida::shmget(h, a[0] as i32, a[1], a[2] as u32),
        30 => memoria_compartida::shmat(h, a[0] as i32, a[1], a[2] as u32),
        31 => memoria_compartida::shmctl(h, a[0] as i32, a[1] as i32, a[2]),
        67 => memoria_compartida::shmdt(h, a[0]),
        64 => semaforos::semget(h, a[0] as i32, a[1] as i32, a[2] as u32),
        65 => semaforos::semop(h, a[0] as i32, a[1], a[2], 0),
        220 => semaforos::semop(h, a[0] as i32, a[1], a[2], a[3]),
        66 => semaforos::semctl(h, a[0] as i32, a[1] as i32, a[2] as i32, a[3]),
        68 => mensajes::msgget(h, a[0] as i32, a[1] as u32),
        69 => mensajes::msgsnd(h, a[0] as i32, a[1], a[2], a[3] as u32),
        70 => mensajes::msgrcv(h, a[0] as i32, a[1], a[2], a[3] as i64, a[4] as u32),
        71 => mensajes::msgctl(h, a[0] as i32, a[1] as i32, a[2]),

        240 => colas_posix::mq_open(h, a[0], a[1] as u32, a[2] as u32, a[3]),
        241 => colas_posix::mq_unlink(h, a[0]),
        242 => colas_posix::mq_timedsend(h, a[0] as i32, a[1], a[2], a[3] as u32, a[4]),
        243 => colas_posix::mq_timedreceive(h, a[0] as i32, a[1], a[2], a[3], a[4]),
        244 => colas_posix::mq_notify(h, a[0] as i32, a[1]),
        245 => colas_posix::mq_getsetattr(h, a[0] as i32, a[1], a[2]),

        // `io_uring` (425..427) apagado y las llamadas viejas de `epoll`.
        _ => Err(Errno::ENOSYS),
    }
}

/// El proceso terminó: se deshace lo que pidió con `SEM_UNDO`.
pub fn al_morir(p: &Proceso) {
    semaforos::al_morir(p);
}

/// El espacio desaparece (salió su último proceso o hizo `exec`).
pub fn al_soltar_espacio(e: &EspacioLinux) {
    memoria_compartida::al_soltar_espacio(e);
    aio::al_soltar_espacio(e);
}

/// `fork`: `hijo` es una copia de `padre`, con sus segmentos enganchados.
pub fn al_copiar_espacio(padre: &EspacioLinux, hijo: &EspacioLinux) {
    memoria_compartida::al_copiar_espacio(padre, hijo);
}

/// `munmap`: lo enganchado que quede entero dentro del rango deja de estarlo.
pub fn al_desmapear(e: &EspacioLinux, direccion: u64, largo: u64) {
    memoria_compartida::al_desmapear(e, direccion, largo);
}
