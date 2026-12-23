//! Instalar manejadores, máscaras y la pila alterna, con el ABI de Linux.

use core::arch::global_asm;

use crate::sis::{self, Espera, R, n};

pub const INT: i32 = 2;
pub const KILL: i32 = 9;
pub const USR1: i32 = 10;
pub const SEGV: i32 = 11;
pub const USR2: i32 = 12;
pub const PIPE: i32 = 13;
pub const ALRM: i32 = 14;
pub const TERM: i32 = 15;
pub const CHLD: i32 = 17;
pub const CONT: i32 = 18;
pub const TSTP: i32 = 20;
pub const TTIN: i32 = 21;
pub const TTOU: i32 = 22;
pub const WINCH: i32 = 28;
pub const SYS: i32 = 31;

pub const CON_INFO: u64 = 4;
pub const EN_PILA: u64 = 0x0800_0000;
pub const REINICIAR: u64 = 0x1000_0000;
const CON_RESTAURADOR: u64 = 0x0400_0000;

#[repr(C)]
pub struct Info {
    pub senal: i32,
    pub error: i32,
    pub codigo: i32,
    pub relleno: i32,
    /// En `SIGSEGV`, la dirección; en las de `kill`, el pid en sus 32 bits bajos.
    pub dato: u64,
}

/// `ucontext` hasta los registros del programa interrumpido.
#[repr(C)]
pub struct Contexto {
    pub banderas: u64,
    pub enlace: u64,
    pub pila: PilaAlterna,
    /// r8..r15, rdi, rsi, rbp, rbx, rdx, rax, rcx, rsp, rip, eflags…
    pub registros: [u64; 23],
}

pub const RIP: usize = 16;

pub type Manejador = extern "C" fn(i32, *const Info, *mut Contexto);

global_asm!(".globl __restaurador", "__restaurador:", "mov eax, 15", "syscall", "ud2");

unsafe extern "C" {
    fn __restaurador();
}

#[repr(C)]
struct Accion {
    manejador: u64,
    banderas: u64,
    restaurador: u64,
    mascara: u64,
}

fn accion(senal: i32, a: &Accion) -> R {
    sis::ll4(n::SIGACTION, senal as u64, a as *const Accion as u64, 0, 8).en("rt_sigaction").map(drop)
}

pub fn atender(senal: i32, m: Manejador, banderas: u64) -> R {
    let restaurador = __restaurador as *const () as u64;
    accion(
        senal,
        &Accion { manejador: m as usize as u64, banderas: banderas | CON_INFO | CON_RESTAURADOR, restaurador, mascara: 0 },
    )
}

pub fn ignorar(senal: i32) -> R {
    accion(senal, &Accion { manejador: 1, banderas: 0, restaurador: 0, mascara: 0 })
}

pub fn de_fabrica(senal: i32) -> R {
    accion(senal, &Accion { manejador: 0, banderas: 0, restaurador: 0, mascara: 0 })
}

pub fn bit(senal: i32) -> u64 {
    1 << (senal - 1)
}

pub const BLOQUEAR: u64 = 0;
pub const DESBLOQUEAR: u64 = 1;

pub fn mascara(como: u64, senales: u64) -> R {
    sis::ll4(n::SIGPROCMASK, como, &senales as *const u64 as u64, 0, 8).en("rt_sigprocmask").map(drop)
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PilaAlterna {
    pub base: u64,
    pub banderas: i32,
    pub relleno: i32,
    pub tamano: u64,
}

pub const EN_USO: i32 = 1;

pub fn mandar_a_este_hilo(senal: i32) -> R {
    let pid = sis::ll0(n::GETPID).en("getpid")?;
    let tid = sis::ll0(n::GETTID).en("gettid")?;
    sis::ll3(n::TGKILL, pid, tid, senal as u64).en("tgkill").map(drop)
}
