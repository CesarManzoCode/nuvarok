//! Yama: a qué procesos puede entrar un depurador sin ser root
//! (`kernel/yama/ptrace_scope` y `PR_SET_PTRACER`).
//!
//! Solo cuenta para tocar a otro proceso (seguirlo, su memoria, sus
//! descriptores); mirarlo lo deciden los permisos de siempre.

use alloc::sync::{Arc, Weak};
use core::sync::atomic::{AtomicU32, Ordering};

use super::espacios::puede_sobre;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::proceso::{Proceso, TABLA};

const CAP_SYS_PTRACE: u32 = 19;

/// `ptrace_scope`: 0 todos, 1 solo a los descendientes y a quien lo permita,
/// 2 solo con `CAP_SYS_PTRACE`, 3 nadie.
static ALCANCE: AtomicU32 = AtomicU32::new(1);

pub fn alcance() -> u32 {
    ALCANCE.load(Ordering::SeqCst)
}

/// Escribir `ptrace_scope`. En 3 se queda ahí.
pub fn fijar_alcance(h: &Hilo, datos: &[u8]) -> Res<()> {
    if !h.credenciales().puede(CAP_SYS_PTRACE) {
        return Err(Errno::EPERM);
    }
    let v: u32 = core::str::from_utf8(datos).ok().and_then(|t| t.trim().parse().ok()).filter(|v| *v <= 3).ok_or(Errno::EINVAL)?;
    ALCANCE.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |antes| (antes != 3 || v == 3).then_some(v)).map_err(|_| Errno::EINVAL)?;
    Ok(())
}

/// A quién dejó entrar un proceso con `PR_SET_PTRACER`.
#[derive(Clone, Default)]
pub enum Permitido {
    #[default]
    Nadie,
    Cualquiera,
    Uno(Weak<Proceso>),
}

/// `prctl(PR_SET_PTRACER, quien)`.
pub fn permitir(h: &Hilo, quien: u64) -> Res {
    let nuevo = match quien as i32 {
        0 => Permitido::Nadie,
        -1 => Permitido::Cualquiera,
        pid => {
            let pid = h.global(pid).map_err(|_| Errno::EINVAL)?;
            let p = TABLA.proceso(pid).or_else(|| TABLA.hilo(pid).map(|t| t.proceso.clone())).ok_or(Errno::EINVAL)?;
            Permitido::Uno(Arc::downgrade(&p))
        }
    };
    *h.proceso.datos.rastreador.tomar() = nuevo;
    Ok(0)
}

/// `p` es `de` o desciende de él.
fn desciende(p: i32, de: i32) -> bool {
    let mut actual = p;
    // Con tope: los padres cambian mientras se sube.
    for _ in 0..4096 {
        if actual == de {
            return true;
        }
        match TABLA.proceso(actual) {
            Some(x) if actual > 1 => actual = x.padre.load(Ordering::SeqCst),
            _ => return false,
        }
    }
    false
}

/// `h` puede entrar a `t`, además de lo que digan los otros permisos.
pub fn deja(h: &Hilo, t: &Hilo) -> bool {
    let (yo, p) = (h.proceso.pid, &t.proceso);
    if yo == p.pid {
        return true;
    }
    let capaz = || puede_sobre(&h.credenciales(), t.credenciales().espacio.as_ref(), CAP_SYS_PTRACE);
    match alcance() {
        0 => true,
        1 => {
            let permitido = p.datos.rastreador.tomar().clone();
            desciende(p.pid, yo)
                || match permitido {
                    Permitido::Nadie => false,
                    Permitido::Cualquiera => true,
                    Permitido::Uno(q) => q.upgrade().is_some_and(|q| !q.es_zombi() && desciende(yo, q.pid)),
                }
                || capaz()
        }
        2 => capaz(),
        _ => false,
    }
}

/// `t` puede pedir que lo siga `padre` (`PTRACE_TRACEME`).
pub fn deja_seguirse(padre: &Hilo, t: &Hilo) -> bool {
    match alcance() {
        0 | 1 => true,
        2 => puede_sobre(&padre.credenciales(), t.credenciales().espacio.as_ref(), CAP_SYS_PTRACE),
        _ => false,
    }
}
