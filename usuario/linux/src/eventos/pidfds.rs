//! `pidfd`: un proceso nombrado por un descriptor.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

use super::base;
use crate::archivo::{Archivo, Estado, o};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, ev};
use crate::hilo::Hilo;
use crate::proceso::{Proceso, TABLA};
use crate::procesos::espacios::puede_sobre;

const CAP_SYS_PTRACE: u32 = 19;

struct PidFd {
    proceso: Arc<Proceso>,
}

impl Archivo for PidFd {
    fn estado(&self, h: &Hilo) -> Res<Estado> {
        Ok(base::estado_anonimo(h, self.proceso.pid as u64, 0))
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        if self.proceso.es_zombi() { ev::LECTURA } else { 0 }
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.proceso.cambio]
    }

    fn nombre(&self) -> String {
        base::nombre_anonimo("[pidfd]")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

/// El `pidfd` de `p` (`CLONE_PIDFD`); quien lo pone le da `O_CLOEXEC`.
pub fn pidfd(p: &Arc<Proceso>) -> Arc<dyn Archivo> {
    Arc::new(PidFd { proceso: p.clone() })
}

/// El proceso que nombra, si es un `pidfd`.
pub fn proceso_de(a: &dyn Archivo) -> Option<Arc<Proceso>> {
    a.como_cualquiera().downcast_ref::<PidFd>().map(|p| p.proceso.clone())
}

pub fn abrir(h: &Hilo, pid: i32, banderas: u32) -> Res {
    if banderas & !o::SIN_ESPERAR != 0 || pid <= 0 {
        return Err(Errno::EINVAL);
    }
    let pid = h.global(pid)?;
    let p = TABLA.proceso(pid).ok_or_else(|| if TABLA.hilo(pid).is_some() { Errno::EINVAL } else { Errno::ESRCH })?;
    base::poner(h, pidfd(&p), o::LEER_ESCRIBIR, banderas | o::CERRAR_AL_EJECUTAR)
}

pub fn getfd(h: &Hilo, pidfd: i32, fd: i32, banderas: u32) -> Res {
    if banderas != 0 {
        return Err(Errno::EINVAL);
    }
    let a = base::abierto(h, pidfd)?;
    let p = proceso_de(&*a.archivo).ok_or(Errno::EBADF)?;
    let otro = p.hilo_principal().filter(|_| !p.es_zombi()).ok_or(Errno::ESRCH)?;
    let (yo, el) = (h.credenciales(), otro.credenciales());
    let mismo = yo.euid == el.uid && yo.euid == el.euid && yo.euid == el.suid;
    if !mismo && !puede_sobre(&yo, el.espacio.as_ref(), CAP_SYS_PTRACE) || !crate::procesos::landlock::alcanza(h, &otro) {
        return Err(Errno::EPERM);
    }
    if !crate::procesos::yama::deja(h, &otro) {
        return Err(Errno::EPERM);
    }
    let abierto = otro.descriptores().obtener(fd)?;
    h.descriptores().poner(abierto, true, 0, base::limite_descriptores(h)).map(i64::from)
}
