//! Hilos con `clone` y sincronización con `futex`.

use core::arch::global_asm;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::sis::{self, Errno, Espera, R, Tiempo, n};
use crate::{decir, exigir, mal, memoria};

const HILOS: usize = 4;
const VUELTAS: u32 = 5000;
const FUTEX_ESPERAR: u64 = 128;
const FUTEX_DESPERTAR: u64 = 129;
/// VM | FS | FILES | SIGHAND | THREAD | SYSVSEM | SETTLS | PARENT_SETTID |
/// CHILD_CLEARTID.
const DE_HILO: u64 = 0x100 | 0x200 | 0x400 | 0x800 | 0x10000 | 0x40000 | 0x80000 | 0x10_0000 | 0x20_0000;

// `clone` con pila propia: el hilo llama `funcion(dato)` y sale con `exit`.
global_asm!(
    ".globl __clonar",
    "__clonar:",
    "mov rax, [rsp + 8]",
    "and rsi, -16",
    "sub rsi, 16",
    "mov [rsi], r9",
    "mov [rsi + 8], rax",
    "mov r10, rcx",
    "mov eax, 56",
    "syscall",
    "test rax, rax",
    "jnz 2f",
    "xor ebp, ebp",
    "pop rax",
    "pop rdi",
    "call rax",
    "mov edi, eax",
    "mov eax, 60",
    "syscall",
    "ud2",
    "2:",
    "ret",
);

unsafe extern "C" {
    fn __clonar(
        banderas: u64,
        pila: u64,
        tid_del_padre: *const AtomicU32,
        tid_del_hijo: *const AtomicU32,
        tls: u64,
        funcion: extern "C" fn(u64) -> i32,
        dato: u64,
    ) -> i64;
}

fn futex(palabra: &AtomicU32, operacion: u64, valor: u32, plazo: Option<&Tiempo>) -> sis::S {
    let plazo = plazo.map_or(0, |t| t as *const Tiempo as u64);
    sis::ll4(n::FUTEX, palabra.as_ptr() as u64, operacion, u64::from(valor), plazo)
}

static CANDADO: AtomicU32 = AtomicU32::new(0);
static mut SUMA: u32 = 0;
static VISTOS: AtomicU32 = AtomicU32::new(0);
static TIDS: [AtomicU64; HILOS] = [const { AtomicU64::new(0) }; HILOS];
static PIDS: [AtomicU64; HILOS] = [const { AtomicU64::new(0) }; HILOS];

fn tomar() {
    while CANDADO.swap(1, Ordering::Acquire) != 0 {
        let plazo = Tiempo::de_ms(100);
        // Cambió, despertó o venció: se vuelve a mirar.
        let _ = futex(&CANDADO, FUTEX_ESPERAR, 1, Some(&plazo));
    }
}

fn soltar() {
    CANDADO.store(0, Ordering::Release);
    // Sin nadie esperando no hace nada.
    let _ = futex(&CANDADO, FUTEX_DESPERTAR, 1, None);
}

extern "C" fn trabajar(i: u64) -> i32 {
    let tls: u64;
    // SEGURIDAD: `fs:0` es la primera palabra del bloque que dio `clone`.
    unsafe { core::arch::asm!("mov {}, fs:0", out(reg) tls, options(nostack, readonly)) };
    if tls == 0x1000 + i {
        VISTOS.fetch_add(1, Ordering::SeqCst);
    }
    let i = i as usize % HILOS;
    TIDS[i].store(sis::ll0(n::GETTID).unwrap_or(0), Ordering::SeqCst);
    PIDS[i].store(sis::ll0(n::GETPID).unwrap_or(0), Ordering::SeqCst);
    for _ in 0..VUELTAS {
        tomar();
        // SEGURIDAD: solo se toca con el candado tomado.
        unsafe { SUMA += 1 };
        soltar();
    }
    0
}

pub fn hilos() -> R {
    decir!("paso: futex solo");
    let palabra = AtomicU32::new(5);
    futex(&palabra, FUTEX_ESPERAR, 4, None).da(sis::EAGAIN, "FUTEX_WAIT con otro valor")?;
    let antes = sis::ahora_ms();
    futex(&palabra, FUTEX_ESPERAR, 5, Some(&Tiempo::de_ms(50))).da(sis::ETIMEDOUT, "FUTEX_WAIT con plazo")?;
    let tardo = sis::ahora_ms() - antes;
    exigir!(tardo >= 45, "FUTEX_WAIT de 50 ms volvió en {} ms", tardo);
    let nadie = futex(&palabra, FUTEX_DESPERTAR, 1, None).en("FUTEX_WAKE")?;
    exigir!(nadie == 0, "FUTEX_WAKE sin nadie: se esperaba 0 y dio {}", nadie);

    decir!("paso: clone");
    let tids = [const { AtomicU32::new(0) }; HILOS];
    let tls = [const { AtomicU64::new(0) }; HILOS];
    let pid = sis::ll0(n::GETPID).en("getpid")?;
    for i in 0..HILOS {
        let pila = memoria::anonima(64 * 1024)?;
        tls[i].store(0x1000 + i as u64, Ordering::SeqCst);
        // SEGURIDAD: la pila y el bloque viven hasta que el hilo termina, que se
        // espera abajo; si no termina, la prueba sale y con ella el hilo.
        let r = unsafe {
            __clonar(DE_HILO, pila + 64 * 1024, &tids[i], &tids[i], tls[i].as_ptr() as u64, trabajar, i as u64)
        };
        if r < 0 {
            mal!("clone del hilo {}: se esperaba su tid y dio {}", i, Errno(-r as i32));
        }
    }
    decir!("paso: unir los hilos");
    let fin = sis::ahora_ms() + 8000;
    for (i, t) in tids.iter().enumerate() {
        loop {
            let tid = t.load(Ordering::SeqCst);
            if tid == 0 {
                break;
            }
            // El núcleo pone 0 y despierta al salir (CHILD_CLEARTID); la
            // operación va sin la marca de privado, como la suya.
            let _ = futex(t, 0, tid, Some(&Tiempo::de_ms(100)));
            exigir!(sis::ahora_ms() < fin, "el hilo {} (tid {}) no terminó en 8 s", i, tid);
        }
    }
    // SEGURIDAD: ya terminaron todos.
    let suma = unsafe { SUMA };
    exigir!(suma == HILOS as u32 * VUELTAS, "con el candado de futex se esperaba {} y da {}", HILOS as u32 * VUELTAS, suma);
    let vistos = VISTOS.load(Ordering::SeqCst);
    exigir!(vistos == HILOS as u32, "CLONE_SETTLS: {} de {} hilos vieron su bloque en fs", vistos, HILOS);
    for i in 0..HILOS {
        let (t, p) = (TIDS[i].load(Ordering::SeqCst), PIDS[i].load(Ordering::SeqCst));
        exigir!(p == pid && t != pid && t != 0, "hilo {}: getpid {} y gettid {}; el proceso es {}", i, p, t, pid);
        exigir!((0..i).all(|j| TIDS[j].load(Ordering::SeqCst) != t), "dos hilos con el mismo tid {}", t);
    }
    Ok(())
}
