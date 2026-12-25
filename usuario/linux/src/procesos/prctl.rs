//! `prctl`, `arch_prctl` y el desvío de llamadas del propio programa.

use alloc::string::String;
use core::sync::atomic::Ordering;

use super::seccomp;
use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::memoria;
use crate::senales::{self, Info, num};
use crate::senales::entrega::Vectorial;
use crate::usuario;

const PUEDE_RECURSOS: u32 = 24;
/// Holgura de los plazos de un hilo, si no la cambió.
const HOLGURA: u64 = 50_000;

/// `PR_SET_SYSCALL_USER_DISPATCH`: las llamadas hechas fuera de
/// `[desde, desde + largo)` dan `SIGSYS` si el selector lo dice.
#[derive(Clone, Copy)]
pub struct Desvio {
    desde: u64,
    largo: u64,
    selector: u64,
}

/// La llamada en curso se desvió: el programa recibe `SIGSYS` en vez de ella.
pub fn desviada(h: &Hilo) -> bool {
    let Some(d) = *h.datos.desvio.tomar() else {
        return false;
    };
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    let (n, rip) = {
        let p = unsafe { h.propio() };
        (p.llamada, p.huesped.registros.rip)
    };
    if rip.wrapping_sub(d.desde) < d.largo {
        return false;
    }
    if d.selector != 0 {
        match usuario::leer::<u8>(d.selector) {
            Ok(0) => return false,
            Ok(1) => {}
            // Un selector que no se lee o no vale.
            _ => {
                seccomp::sin_llamada(h);
                senales::forzar(h, Info::del_sistema(num::SEGV));
                return true;
            }
        }
    }
    seccomp::sin_llamada(h);
    // SYS_USER_DISPATCH.
    senales::forzar(h, seccomp::aviso(2, 0, rip, n));
    true
}

fn desviar(h: &Hilo, a: &Args) -> Res {
    let [_, modo, desde, largo, selector, _] = *a;
    let nuevo = match modo {
        0 if desde != 0 || largo != 0 || selector != 0 => return Err(Errno::EINVAL),
        0 => None,
        1 => {
            if desde != 0 && desde.checked_add(largo).is_none_or(|f| f <= desde) {
                return Err(Errno::EINVAL);
            }
            if selector != 0 {
                usuario::comprobar(selector, 1)?;
            }
            Some(Desvio { desde, largo, selector })
        }
        _ => return Err(Errno::EINVAL),
    };
    *h.datos.desvio.tomar() = nuevo;
    vigilar(h);
    Ok(0)
}

/// Si hay que mirar algo antes de cada llamada.
pub fn vigilar(h: &Hilo) {
    let si = h.datos.desvio.tomar().is_some() || h.datos.filtros.tomar().activo();
    h.datos.vigilado.store(si, Ordering::SeqCst);
}

pub fn atender(h: &Hilo, a: &Args) -> Res {
    let [opcion, a2, a3, a4, a5, _] = *a;
    if let Some(r) = crate::sistema::identidad::prctl(h, opcion, a2, a3) {
        return r;
    }
    let p = &h.proceso;
    let si_o_no = |v: bool| Ok(i64::from(v));
    let sin_mas = |v: &[u64]| if v.iter().all(|x| *x == 0) { Ok(()) } else { Err(Errno::EINVAL) };
    match opcion as i32 {
        // PDEATHSIG.
        1 => {
            if a2 > num::MAXIMA as u64 {
                return Err(Errno::EINVAL);
            }
            p.senal_muerte_padre.store(a2 as i32, Ordering::SeqCst);
            Ok(0)
        }
        2 => usuario::escribir(a2, &p.senal_muerte_padre.load(Ordering::SeqCst)).map(|()| 0),
        // DUMPABLE.
        3 => Ok(i64::from(p.volcable.load(Ordering::Relaxed))),
        4 => {
            if a2 > 1 {
                return Err(Errno::EINVAL);
            }
            p.volcable.store(a2 as u32, Ordering::Relaxed);
            Ok(0)
        }
        // TIMING: solo el estadístico.
        13 => Ok(0),
        14 => sin_mas(&[a2]).map(|()| 0),
        // NAME.
        15 => {
            let mut b = [0u8; 15];
            for (i, x) in b.iter_mut().enumerate() {
                *x = usuario::leer::<u8>(a2.checked_add(i as u64).ok_or(Errno::EFAULT)?)?;
                if *x == 0 {
                    break;
                }
            }
            let n = b.iter().position(|x| *x == 0).unwrap_or(b.len());
            *h.nombre.tomar() = String::from_utf8_lossy(&b[..n]).into_owned();
            Ok(0)
        }
        16 => {
            let mut b = [0u8; 16];
            let nombre = h.nombre.tomar().clone();
            let n = nombre.len().min(15);
            b[..n].copy_from_slice(&nombre.as_bytes()[..n]);
            usuario::escribir(a2, &b).map(|()| 0)
        }
        // SECCOMP.
        21 => Ok(i64::from(h.datos.filtros.tomar().modo())),
        22 => match a2 {
            1 => seccomp::estricto(h),
            2 => seccomp::filtrar(h, 0, a3),
            _ => Err(Errno::EINVAL),
        },
        // TSC: siempre se puede leer; el núcleo no lo sabe prohibir por hilo.
        25 => usuario::escribir(a2, &1i32).map(|()| 0),
        26 => if a2 == 1 { Ok(0) } else { Err(Errno::EINVAL) },
        // TIMERSLACK.
        29 => {
            h.datos.holgura.store(if a2 as i64 <= 0 { 0 } else { a2 }, Ordering::Relaxed);
            Ok(0)
        }
        30 => {
            let v = h.datos.holgura.load(Ordering::Relaxed);
            Ok(if v == 0 { HOLGURA } else { v } as i64)
        }
        // TASK_PERF_EVENTS: no hay contadores que apagar.
        31 | 32 => Ok(0),
        // MCE_KILL: se guarda la política; 2 es la de fábrica.
        33 => {
            sin_mas(&[a4, a5])?;
            let v = match (a2, a3) {
                (0, 0) => 0,
                // 0 = tarde, 1 = temprano, 2 = la de fábrica; se guarda más uno.
                (1, 0..=2) => a3 as u32 + 1,
                _ => return Err(Errno::EINVAL),
            };
            p.datos.fallo_memoria.store(if v == 3 { 0 } else { v }, Ordering::Relaxed);
            Ok(0)
        }
        34 => {
            sin_mas(&[a2, a3, a4, a5])?;
            Ok(match p.datos.fallo_memoria.load(Ordering::Relaxed) {
                0 => 2,
                v => i64::from(v - 1),
            })
        }
        // MM: mover los límites que muestra `/proc`.
        35 => Err(if h.credenciales().puede(PUEDE_RECURSOS) { Errno::EINVAL } else { Errno::EPERM }),
        // CHILD_SUBREAPER.
        36 => {
            p.cosechador.store(a2 != 0, Ordering::SeqCst);
            Ok(0)
        }
        37 => usuario::escribir(a2, &i32::from(p.cosechador.load(Ordering::SeqCst))).map(|()| 0),
        // NO_NEW_PRIVS.
        38 => {
            sin_mas(&[a3, a4, a5])?;
            if a2 != 1 {
                return Err(Errno::EINVAL);
            }
            p.no_privilegios_nuevos.store(true, Ordering::SeqCst);
            Ok(0)
        }
        39 => sin_mas(&[a2, a3, a4, a5]).and_then(|()| si_o_no(p.no_privilegios_nuevos.load(Ordering::SeqCst))),
        // GET_TID_ADDRESS.
        40 => usuario::escribir(a2, &h.limpiar_tid.load(Ordering::Relaxed)).map(|()| 0),
        // THP_DISABLE.
        41 => {
            sin_mas(&[a3, a4, a5])?;
            p.datos.sin_paginas_grandes.store(a2 != 0, Ordering::Relaxed);
            Ok(0)
        }
        42 => sin_mas(&[a2, a3, a4, a5]).and_then(|()| si_o_no(p.datos.sin_paginas_grandes.load(Ordering::Relaxed))),
        59 => desviar(h, a),
        // MDWE: REFUSE_EXEC_GAIN y NO_INHERIT. Una vez puesto, no se quita.
        65 => {
            sin_mas(&[a3, a4, a5])?;
            let m = h.memoria();
            if !matches!(a2, 0 | 1 | 3) {
                return Err(Errno::EINVAL);
            }
            let antes = m.sin_ganar_ejecucion.load(Ordering::Relaxed);
            if antes != 0 && u64::from(antes) != a2 {
                return Err(Errno::EPERM);
            }
            m.sin_ganar_ejecucion.store(a2 as u32, Ordering::Relaxed);
            Ok(0)
        }
        66 => sin_mas(&[a2, a3, a4, a5]).map(|()| i64::from(h.memoria().sin_ganar_ejecucion.load(Ordering::Relaxed))),
        // PR_SET_PTRACER.
        0x5961_6d61 => super::yama::permitir(h, a2),
        // PR_SET_VMA con PR_SET_VMA_ANON_NAME.
        0x5356_4d41 if a2 == 0 => {
            let nombre = if a5 == 0 { None } else { Some(usuario::leer_cadena(a5, 79, Errno::EINVAL)?) };
            let nombre = match &nombre {
                None => None,
                Some(n) => {
                    if n.iter().any(|c| !(0x20..0x7f).contains(c) || b"\\`$[]".contains(c)) {
                        return Err(Errno::EINVAL);
                    }
                    Some(core::str::from_utf8(n).map_err(|_| Errno::EINVAL)?)
                }
            };
            memoria::llamadas::nombrar(&h.memoria(), a3, a4, nombre).map(|()| 0)
        }
        // Lo de otros procesadores y lo que un Linux puede no tener: KSM,
        // reparto de núcleos, mitigaciones por hilo, pila sombra.
        _ => Err(Errno::EINVAL),
    }
}

/// `arch_prctl(orden, dir)`.
pub fn arquitectura(h: &Hilo, orden: u64, dir: u64) -> Res {
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    let r = &mut unsafe { h.propio() }.huesped.registros;
    match orden {
        // SET_GS, SET_FS, GET_FS, GET_GS.
        0x1001 | 0x1002 => {
            if dir >= 1 << 47 {
                return Err(Errno::EPERM);
            }
            if orden == 0x1001 {
                r.gs_base = dir;
            } else {
                r.fs_base = dir;
            }
            Ok(0)
        }
        0x1003 => usuario::escribir(dir, &r.fs_base).map(|()| 0),
        0x1004 => usuario::escribir(dir, &r.gs_base).map(|()| 0),
        // CPUID: siempre se puede usar.
        0x1011 => Ok(1),
        0x1012 => Err(Errno::ENODEV),
        // XCOMP: el núcleo guarda todo lo que activó, sin pedir permiso.
        0x1021 | 0x1022 => usuario::escribir(dir, &Vectorial::xcr0()).map(|()| 0),
        0x1023 => match dir {
            0..=63 if Vectorial::xcr0() & 1 << dir != 0 => Ok(0),
            0..=63 => Err(Errno::EOPNOTSUPP),
            _ => Err(Errno::EINVAL),
        },
        _ => Err(Errno::EINVAL),
    }
}
