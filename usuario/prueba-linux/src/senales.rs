//! Señales: pila alterna, máscara, `EINTR`, `SA_RESTART` y los relojes.

use core::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};

use crate::senal::{self, Contexto, Info, PilaAlterna};
use crate::sis::{self, Espera, R, n};
use crate::{decir, exigir, hijos, memoria};

static VECES: AtomicU32 = AtomicU32::new(0);
static SENAL: AtomicI32 = AtomicI32::new(0);
static REMITENTE: AtomicU64 = AtomicU64::new(0);
static PILA_DEL_MANEJADOR: AtomicU64 = AtomicU64::new(0);
static BANDERAS_DE_PILA: AtomicI32 = AtomicI32::new(0);

extern "C" fn anotar(s: i32, info: *const Info, _c: *mut Contexto) {
    let local = 0u8;
    PILA_DEL_MANEJADOR.store(&local as *const u8 as u64, Ordering::SeqCst);
    let mut pila = PilaAlterna { base: 0, banderas: 0, relleno: 0, tamano: 0 };
    if sis::ll2(n::SIGALTSTACK, 0, &mut pila as *mut PilaAlterna as u64).is_ok() {
        BANDERAS_DE_PILA.store(pila.banderas, Ordering::SeqCst);
    }
    // SEGURIDAD: el núcleo da `info` válida mientras corre el manejador.
    REMITENTE.store(unsafe { (*info).dato } & 0xffff_ffff, Ordering::SeqCst);
    SENAL.store(s, Ordering::SeqCst);
    VECES.fetch_add(1, Ordering::SeqCst);
}

fn veces() -> u32 {
    VECES.load(Ordering::SeqCst)
}

/// Un hijo que a los 100 ms manda `USR1` y a los `escribir` ms un byte.
fn avisador(tubo: u64, escribir: u64) -> R<u64> {
    let padre = sis::ll0(n::GETPID).en("getpid")?;
    hijos::bifurcar(|| {
        sis::dormir(100);
        sis::ll2(n::KILL, padre, senal::USR1 as u64).en("kill al padre")?;
        sis::dormir(escribir);
        sis::escribir(tubo, b"x").en("escribir al padre")?;
        Ok(())
    })
}

pub fn senales() -> R {
    decir!("paso: sigaltstack y SA_SIGINFO");
    let pila = memoria::anonima(64 * 1024)?;
    let alterna = PilaAlterna { base: pila, banderas: 0, relleno: 0, tamano: 64 * 1024 };
    sis::ll2(n::SIGALTSTACK, &alterna as *const PilaAlterna as u64, 0).en("sigaltstack")?;
    senal::atender(senal::USR1, anotar, senal::EN_PILA)?;
    senal::mandar_a_este_hilo(senal::USR1)?;
    exigir!(veces() == 1, "SIGUSR1 a sí mismo: se esperaba entregada al volver de tgkill y corrió {} veces", veces());
    exigir!(SENAL.load(Ordering::SeqCst) == senal::USR1, "el manejador recibió la señal {}", SENAL.load(Ordering::SeqCst));
    let pid = sis::ll0(n::GETPID).en("getpid")?;
    let de = REMITENTE.load(Ordering::SeqCst);
    exigir!(de == pid, "si_pid: se esperaba {} y es {}", pid, de);
    let sp = PILA_DEL_MANEJADOR.load(Ordering::SeqCst);
    exigir!((pila..pila + 64 * 1024).contains(&sp), "SA_ONSTACK: el manejador corrió con la pila en {:#x}, fuera de {:#x}", sp, pila);
    let b = BANDERAS_DE_PILA.load(Ordering::SeqCst);
    exigir!(b & senal::EN_USO != 0, "sigaltstack dentro del manejador: se esperaba SS_ONSTACK y dio {}", b);

    decir!("paso: máscara y pendientes");
    senal::atender(senal::USR2, anotar, 0)?;
    senal::mascara(senal::BLOQUEAR, senal::bit(senal::USR2))?;
    senal::mandar_a_este_hilo(senal::USR2)?;
    exigir!(veces() == 1, "una señal bloqueada se entregó");
    let mut pendientes = 0u64;
    sis::ll2(n::SIGPENDING, &mut pendientes as *mut u64 as u64, 8).en("rt_sigpending")?;
    exigir!(pendientes & senal::bit(senal::USR2) != 0, "rt_sigpending: se esperaba SIGUSR2 y da {:#x}", pendientes);
    senal::mascara(senal::DESBLOQUEAR, senal::bit(senal::USR2))?;
    exigir!(veces() == 2, "al desbloquear: se esperaba entregada y van {} veces", veces());

    decir!("paso: EINTR");
    let (lee, escribe) = sis::tubo(0)?;
    senal::atender(senal::USR1, anotar, 0)?;
    let mut b = [0u8; 1];
    let hijo = avisador(escribe, 700)?;
    let r = sis::leer(lee, &mut b);
    r.da(sis::EINTR, "read cortado por una señal sin SA_RESTART")?;
    exigir!(veces() == 3, "EINTR sin que corriera el manejador");
    sis::leer_con_plazo(lee, &mut b, "lo que escribe el hijo después")?;
    hijos::esperar_que(hijo, 0, hijos::SALIO_BIEN, "el hijo que avisa")?;

    decir!("paso: SA_RESTART");
    senal::atender(senal::USR1, anotar, senal::REINICIAR)?;
    let hijo = avisador(escribe, 300)?;
    let leidos = sis::leer(lee, &mut b).en("read con SA_RESTART, que debe seguir tras la señal")?;
    exigir!(leidos == 1 && veces() == 4, "SA_RESTART: se esperaba 1 byte y el manejador; leyó {} y van {}", leidos, veces());
    hijos::esperar_que(hijo, 0, hijos::SALIO_BIEN, "el hijo que avisa")?;

    decir!("paso: nanosleep cortado y setitimer");
    senal::atender(senal::ALRM, anotar, 0)?;
    // Intervalo cero y un disparo a los 50 ms: {it_interval, it_value} en µs.
    let reloj: [i64; 4] = [0, 0, 0, 50_000];
    sis::ll3(n::SETITIMER, 0, reloj.as_ptr() as u64, 0).en("setitimer")?;
    let pedido = sis::Tiempo::de_ms(3000);
    let mut queda = sis::Tiempo::default();
    sis::ll2(n::NANOSLEEP, &pedido as *const sis::Tiempo as u64, &mut queda as *mut sis::Tiempo as u64)
        .da(sis::EINTR, "nanosleep cortado por SIGALRM")?;
    exigir!(queda.segundos >= 1, "nanosleep cortado: se esperaba más de 1 s por dormir y quedan {} s", queda.segundos);
    exigir!(veces() == 5 && SENAL.load(Ordering::SeqCst) == senal::ALRM, "no llegó SIGALRM");

    decir!("paso: SIGCHLD");
    senal::atender(senal::CHLD, anotar, senal::REINICIAR)?;
    let hijo = hijos::bifurcar(|| Ok(()))?;
    hijos::esperar_que(hijo, 0, hijos::SALIO_BIEN, "el hijo")?;
    exigir!(veces() == 6 && SENAL.load(Ordering::SeqCst) == senal::CHLD, "no llegó SIGCHLD");

    decir!("paso: acción de fábrica");
    let hijo = hijos::bifurcar(|| {
        senal::de_fabrica(senal::TERM)?;
        senal::mandar_a_este_hilo(senal::TERM)?;
        Err(sis::Mal)
    })?;
    hijos::esperar_que(hijo, 0, hijos::matado(senal::TERM), "SIGTERM sin manejador")?;
    sis::ll2(n::KILL, pid, 65).da(sis::EINVAL, "kill con la señal 65")?;
    Ok(())
}
