//! Tuberías, `poll`, `epoll` y los descriptores de avisos.

use crate::senal;
use crate::sis::{self, Espera, POLLHUP, POLLIN, POLLOUT, R, Tiempo, n};
use crate::{decir, exigir, ruta};

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Suceso {
    sucesos: u32,
    dato: u64,
}

const EPOLLIN: u32 = 1;
const EPOLLET: u32 = 1 << 31;
const EPOLLONESHOT: u32 = 1 << 30;

fn epoll_ctl(ep: u64, operacion: u64, fd: u64, sucesos: u32, dato: u64) -> R {
    let e = Suceso { sucesos, dato };
    sis::ll4(n::EPOLL_CTL, ep, operacion, fd, &e as *const Suceso as u64).en("epoll_ctl").map(drop)
}

/// Cuántos sucesos hay en `ms` y el primero.
fn epoll_wait(ep: u64, ms: u64) -> R<(u64, u32, u64)> {
    let mut e = [Suceso { sucesos: 0, dato: 0 }; 4];
    let n_ = sis::ll4(n::EPOLL_WAIT, ep, e.as_mut_ptr() as u64, 4, ms).en("epoll_wait")?;
    let primero = e[0];
    Ok((n_, { primero.sucesos }, { primero.dato }))
}

fn leer_u64(fd: u64, que: &str) -> R<u64> {
    let mut b = [0u8; 8];
    let leidos = sis::leer(fd, &mut b).en(que)?;
    exigir!(leidos == 8, "{}: se esperaban 8 bytes y llegaron {}", que, leidos);
    Ok(u64::from_le_bytes(b))
}

fn tuberias() -> R {
    decir!("paso: pipe");
    let (lee, escribe) = sis::tubo(sis::SIN_ESPERAR)?;
    let mut b = [0u8; 16];
    sis::leer(lee, &mut b).da(sis::EAGAIN, "leer una tubería vacía con O_NONBLOCK")?;
    let p = sis::sondear(lee, POLLIN, 30)?;
    exigir!(p == 0, "poll de una tubería vacía: se esperaba 0 y da {:#x}", p);
    let p = sis::sondear(escribe, POLLOUT, 0)?;
    exigir!(p & POLLOUT != 0, "poll: la punta de escribir no dice POLLOUT ({:#x})", p);
    sis::escribir(escribe, b"datos").en("escribir en la tubería")?;
    let p = sis::sondear(lee, POLLIN, 1000)?;
    exigir!(p & POLLIN != 0, "poll con datos: se esperaba POLLIN y da {:#x}", p);
    let k = sis::leer(lee, &mut b).en("leer de la tubería")? as usize;
    exigir!(&b[..k] == b"datos", "de la tubería se esperaba «datos» y salió «{}»", sis::texto(&b[..k]));
    let mut llenado = 0;
    let trozo = [0u8; 4096];
    while llenado < 1 << 24 {
        match sis::escribir(escribe, &trozo) {
            Ok(k) => llenado += k,
            Err(sis::Errno(sis::EAGAIN)) => break,
            e => {
                e.en("llenar la tubería")?;
            }
        }
    }
    exigir!((4096..1 << 24).contains(&llenado), "la tubería se llenó con {} bytes", llenado);
    sis::cerrar(escribe, "cerrar la punta de escribir")?;
    let p = sis::sondear(lee, POLLIN, 1000)?;
    exigir!(p & POLLHUP != 0, "poll sin escritores: se esperaba POLLHUP y da {:#x}", p);
    while sis::leer(lee, &mut b).en("vaciar la tubería")? != 0 {}
    sis::cerrar(lee, "cerrar")?;

    let (lee, escribe) = sis::tubo(0)?;
    sis::cerrar(lee, "cerrar la punta de leer")?;
    senal::ignorar(senal::PIPE)?;
    sis::escribir(escribe, b"x").da(sis::EPIPE, "escribir sin lectores con SIGPIPE ignorada")?;
    sis::cerrar(escribe, "cerrar")?;
    reabrir_tuberias()
}

/// Lo que hacen `cat /dev/stdin` y `<(orden)`: reabrir una tubería por su descriptor no
/// espera a nadie, tampoco si quien escribía ya terminó.
fn reabrir_tuberias() -> R {
    let mut b = [0u8; 16];
    for carpeta in ["/proc/self/fd", "/dev/fd"] {
        decir!("paso: reabrir una tubería por {}", carpeta);
        let (lee, escribe) = sis::tubo(0)?;
        let otra = sis::abrir(&ruta!("{}/{}", carpeta, escribe), 1, 0).en("reabrir la punta de escribir")?;
        sis::escribir(otra, b"datos").en("escribir en la punta reabierta")?;
        sis::cerrar(otra, "cerrar la reabierta")?;
        sis::cerrar(escribe, "cerrar la punta de escribir")?;
        let otra = sis::abrir(&ruta!("{}/{}", carpeta, lee), 0, 0).en("reabrir la de leer sin escritores")?;
        let k = sis::leer(otra, &mut b).en("leer de la punta reabierta")? as usize;
        exigir!(&b[..k] == b"datos", "de la reabierta se esperaba «datos» y salió «{}»", sis::texto(&b[..k]));
        let k = sis::leer(otra, &mut b).en("leer hasta el final")?;
        exigir!(k == 0, "sin escritores se esperaba el final y salieron {} bytes", k);
        sis::cerrar(otra, "cerrar la reabierta")?;
        sis::cerrar(lee, "cerrar la punta de leer")?;
    }
    Ok(())
}

fn con_epoll() -> R {
    decir!("paso: epoll");
    let (lee, escribe) = sis::tubo(0)?;
    let ep = sis::ll1(n::EPOLL_CREATE1, 0).en("epoll_create1")?;
    epoll_ctl(ep, 1, lee, EPOLLIN, 42)?;
    let (k, _, _) = epoll_wait(ep, 20)?;
    exigir!(k == 0, "epoll sin datos: se esperaban 0 sucesos y hay {}", k);
    sis::escribir(escribe, b"x").en("escribir")?;
    let (k, s, d) = epoll_wait(ep, 1000)?;
    exigir!(k == 1 && s & EPOLLIN != 0 && d == 42, "epoll: se esperaba 1 suceso EPOLLIN con dato 42 y son {} ({:#x}, {})", k, s, d);
    let (k, _, _) = epoll_wait(ep, 0)?;
    exigir!(k == 1, "epoll por nivel: lo no leído se vuelve a decir; dio {}", k);
    epoll_ctl(ep, 3, lee, EPOLLIN | EPOLLET, 43)?;
    let (k, _, _) = epoll_wait(ep, 100)?;
    let (k2, _, _) = epoll_wait(ep, 30)?;
    exigir!(k == 1 && k2 == 0, "EPOLLET: se esperaba 1 y después 0, dio {} y {}", k, k2);
    epoll_ctl(ep, 3, lee, EPOLLIN | EPOLLONESHOT, 44)?;
    let (k, _, _) = epoll_wait(ep, 100)?;
    sis::escribir(escribe, b"y").en("escribir")?;
    let (k2, _, _) = epoll_wait(ep, 30)?;
    exigir!(k == 1 && k2 == 0, "EPOLLONESHOT: se esperaba 1 y después 0, dio {} y {}", k, k2);
    sis::ll4(n::EPOLL_CTL, ep, 1, lee, &Suceso { sucesos: EPOLLIN, dato: 0 } as *const Suceso as u64)
        .da(sis::EEXIST, "agregar dos veces el mismo descriptor")?;
    epoll_ctl(ep, 2, lee, 0, 0)?;
    for fd in [ep, lee, escribe] {
        sis::cerrar(fd, "cerrar")?;
    }
    Ok(())
}

fn avisos() -> R {
    decir!("paso: eventfd");
    let e = sis::ll2(n::EVENTFD2, 0, sis::SIN_ESPERAR).en("eventfd2")?;
    for v in [3u64, 4] {
        sis::escribir(e, &v.to_le_bytes()).en("escribir al eventfd")?;
    }
    let v = leer_u64(e, "leer el eventfd")?;
    exigir!(v == 7, "eventfd: se esperaba 7 y da {}", v);
    sis::leer(e, &mut [0; 8]).da(sis::EAGAIN, "leer un eventfd en cero")?;
    // EFD_SEMAPHORE.
    let s = sis::ll2(n::EVENTFD2, 2, 1 | sis::SIN_ESPERAR).en("eventfd2 semáforo")?;
    let (a, b) = (leer_u64(s, "semáforo")?, leer_u64(s, "semáforo")?);
    exigir!(a == 1 && b == 1, "semáforo: se esperaba 1 y 1, dio {} y {}", a, b);
    sis::leer(s, &mut [0; 8]).da(sis::EAGAIN, "semáforo agotado")?;

    decir!("paso: timerfd");
    let t = sis::ll2(n::TIMERFD_CREATE, 1, 0).en("timerfd_create")?;
    let una = [Tiempo::default(), Tiempo::de_ms(50)];
    let antes = sis::ahora_ms();
    sis::ll4(n::TIMERFD_SETTIME, t, 0, una.as_ptr() as u64, 0).en("timerfd_settime")?;
    let p = sis::sondear(t, POLLIN, 3000)?;
    exigir!(p & POLLIN != 0, "timerfd de 50 ms: no venció en 3 s");
    let tardo = sis::ahora_ms() - antes;
    let veces = leer_u64(t, "leer el timerfd")?;
    exigir!(veces == 1 && tardo >= 45, "timerfd: {} vencimientos tras {} ms", veces, tardo);
    let cada = [Tiempo::de_ms(20), Tiempo::de_ms(20)];
    sis::ll4(n::TIMERFD_SETTIME, t, 0, cada.as_ptr() as u64, 0).en("timerfd periódico")?;
    sis::dormir(110);
    let veces = leer_u64(t, "leer el timerfd periódico")?;
    exigir!(veces >= 3, "timerfd cada 20 ms: se esperaban 3 o más en 110 ms y son {}", veces);

    decir!("paso: signalfd");
    let cual = senal::bit(senal::USR1);
    senal::mascara(senal::BLOQUEAR, cual)?;
    let f = sis::ll4(n::SIGNALFD4, u64::MAX, &cual as *const u64 as u64, 8, 0).en("signalfd4")?;
    let pid = sis::ll0(n::GETPID).en("getpid")?;
    sis::ll2(n::KILL, pid, senal::USR1 as u64).en("kill a sí mismo")?;
    let p = sis::sondear(f, POLLIN, 1000)?;
    exigir!(p & POLLIN != 0, "signalfd: la señal pendiente no lo hace legible");
    let mut info = [0u32; 32];
    let k = sis::ll3(n::LEER, f, info.as_mut_ptr() as u64, 128).en("leer el signalfd")?;
    exigir!(k == 128 && info[0] == senal::USR1 as u32 && u64::from(info[3]) == pid, "signalfd: {} bytes, señal {}, pid {}", k, info[0], info[3]);
    Ok(())
}

pub fn eventos() -> R {
    tuberias()?;
    con_epoll()?;
    avisos()
}
