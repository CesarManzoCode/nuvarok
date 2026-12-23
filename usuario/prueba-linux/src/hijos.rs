//! `fork` y la espera de los hijos, siempre con plazo.

use crate::sis::{self, Errno, Espera, R, S, n};
use crate::{exigir, mal};

/// Cómo acabó (o se detuvo) un hijo, como lo da `wait4`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Estado(pub i32);

impl core::fmt::Display for Estado {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let s = self.0;
        match s & 0xff {
            0 => write!(f, "salió con {}", s >> 8 & 0xff),
            0x7f => write!(f, "se detuvo con la señal {}", s >> 8 & 0xff),
            0xff if s == 0xffff => write!(f, "continuó"),
            _ => write!(f, "lo mató la señal {}", s & 0x7f),
        }
    }
}

pub const SALIO_BIEN: Estado = Estado(0);

pub fn salio(codigo: i32) -> Estado {
    Estado(codigo << 8)
}
pub fn matado(senal: i32) -> Estado {
    Estado(senal)
}
pub fn detenido(senal: i32) -> Estado {
    Estado(senal << 8 | 0x7f)
}
pub const CONTINUADO: Estado = Estado(0xffff);

pub const SIN_COLGAR: u64 = 1;
pub const DETENIDOS: u64 = 2;
pub const CONTINUADOS: u64 = 8;

/// `fork`; el hijo corre `hijo` y sale con 0 si salió bien y 1 si no.
pub fn bifurcar(hijo: impl FnOnce() -> R) -> R<u64> {
    match sis::ll0(n::FORK).en("fork")? {
        0 => sis::salir(if hijo().is_ok() { 0 } else { 1 }),
        pid => Ok(pid),
    }
}

pub fn wait4(pid: i64, opciones: u64, estado: &mut i32) -> S {
    sis::ll4(n::WAIT4, pid as u64, estado as *mut i32 as u64, opciones, 0)
}

/// Espera a lo más 8 s a que `pid` cambie; si no, lo mata.
pub fn esperar(pid: u64, opciones: u64, que: &str) -> R<Estado> {
    let fin = sis::ahora_ms() + 8000;
    let mut estado = 0;
    loop {
        match wait4(pid as i64, opciones | SIN_COLGAR, &mut estado) {
            Ok(0) => {}
            Ok(_) => return Ok(Estado(estado)),
            Err(Errno(sis::EINTR)) => {}
            Err(e) => mal!("{}: wait4({}) dio {}", que, pid as i64, e),
        }
        if sis::ahora_ms() > fin {
            // Para que no quede corriendo; si ya no está, no importa.
            let _ = sis::ll2(n::KILL, pid, 9);
            mal!("{}: se esperaba que el hijo {} cambiara en 8 s y sigue igual", que, pid as i64);
        }
        sis::dormir(5);
    }
}

/// Espera a que `pid` acabe (o se detenga) como se dice.
pub fn esperar_que(pid: u64, opciones: u64, esperado: Estado, que: &str) -> R {
    let e = esperar(pid, opciones, que)?;
    exigir!(e == esperado, "{}: se esperaba que el hijo {} y {}", que, esperado, e);
    Ok(())
}
