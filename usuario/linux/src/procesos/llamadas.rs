//! Las llamadas de procesos: reparto entre los archivos de este módulo y las
//! que solo miran o cambian un dato (identidad, grupos, sesiones, `kcmp`).

use alloc::sync::Arc;
use core::cmp::Ordering as Orden;
use core::sync::atomic::Ordering;

use super::nacer::{self, clon};
use super::{carga, espacios, fin, futex, landlock, planificacion, prctl, ptrace, rseq, seccomp};
use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::memoria::llamadas::puede_ver;
use crate::proceso::{Proceso, TABLA};
use crate::usuario;

/// `sizeof(struct robust_list_head)`.
const LISTA_ROBUSTA: u64 = 24;

pub fn atender(h: &Hilo, n: u64, a: &Args) -> Res {
    let p = &h.proceso;
    match n {
        24 | 140..=148 | 203 | 204 | 251 | 252 | 309 | 314 | 315 => planificacion::atender(h, n, a),
        39 => Ok(i64::from(p.pid_visto)),
        56 => nacer::clone(&propio(h)?, a),
        57 => nacer::fork(&propio(h)?),
        58 => nacer::vfork(&propio(h)?),
        59 => carga::execve(&propio(h)?, a[0], a[1], a[2]),
        60 => {
            fin::terminar_hilo(h, codigo(a[0]));
            Ok(0)
        }
        61 => fin::wait4(h, a),
        101 => ptrace::atender(h, n, a),
        109 => poner_grupo(h, a[0] as i32, a[1] as i32),
        110 => Ok(i64::from(h.visto(p.padre.load(Ordering::SeqCst)))),
        111 => Ok(i64::from(h.visto(p.grupo.load(Ordering::SeqCst)))),
        112 => nueva_sesion(h),
        // El 1 es el primero de su grupo y de su sesión.
        121 | 124 if super::uno::es(h, a[0] as i32) => Ok(i64::from(super::uno::UNO)),
        121 => Ok(i64::from(h.visto(cual(h, a[0] as i32)?.grupo.load(Ordering::SeqCst)))),
        124 => Ok(i64::from(h.visto(cual(h, a[0] as i32)?.sesion.load(Ordering::SeqCst)))),
        135 => {
            let nueva = a[0] as u32;
            // Todo unos solo pregunta.
            let vieja = if nueva == u32::MAX {
                p.personalidad.load(Ordering::Relaxed)
            } else {
                p.personalidad.swap(u64::from(nueva), Ordering::Relaxed)
            };
            Ok(vieja as i64)
        }
        157 => prctl::atender(h, a),
        158 => prctl::arquitectura(h, a[0], a[1]),
        186 => Ok(i64::from(h.tid_visto)),
        202 => futex::atender(h, a),
        449 | 454..=456 => futex::atender_nuevas(h, n, a),
        218 => {
            h.limpiar_tid.store(a[0], Ordering::Relaxed);
            Ok(i64::from(h.tid_visto))
        }
        231 => {
            fin::terminar_proceso(h, codigo(a[0]));
            Ok(0)
        }
        247 => fin::waitid(h, a),
        272 => separar(h, a[0]),
        273 => {
            if a[1] != LISTA_ROBUSTA {
                return Err(Errno::EINVAL);
            }
            h.lista_robusta.store(a[0], Ordering::Relaxed);
            Ok(0)
        }
        274 => lista_robusta(h, a[0] as i32, a[1], a[2]),
        308 => super::entrar::setns(h, a[0] as i32, a[1]),
        312 => comparar(h, a),
        317 => seccomp::atender(h, a[0] as u32, a[1] as u32, a[2]),
        322 => carga::execveat(&propio(h)?, a),
        334 => rseq::registrar(h, a[0], a[1] as u32, a[2] as u32, a[3] as u32),
        444..=446 => landlock::atender(h, n, a),
        435 => nacer::clone3(&propio(h)?, a[0], a[1]),
        // `set_thread_area` y `get_thread_area` son de 32 bits.
        _ => Err(Errno::ENOSYS),
    }
}

/// El código de `exit` como lo da `wait4`.
fn codigo(v: u64) -> i32 {
    ((v & 0xff) << 8) as i32
}

/// El mismo hilo, para quien lo tiene que guardar.
fn propio(h: &Hilo) -> Res<Arc<Hilo>> {
    TABLA.hilo(h.tid).ok_or(Errno::ESRCH)
}

/// El proceso `pid`; 0 es el que llama.
fn cual(h: &Hilo, pid: i32) -> Res<Arc<Proceso>> {
    if pid == 0 {
        return Ok(h.proceso.clone());
    }
    let pid = h.global(pid)?;
    TABLA.proceso(pid).or_else(|| TABLA.hilo(pid).map(|o| o.proceso.clone())).ok_or(Errno::ESRCH)
}

fn poner_grupo(h: &Hilo, pid: i32, grupo: i32) -> Res {
    let yo = &h.proceso;
    if grupo < 0 {
        return Err(Errno::EINVAL);
    }
    let pid = if pid == 0 { yo.pid } else { h.global(pid)? };
    let grupo = if grupo == 0 { pid } else { h.global(grupo).map_err(|_| Errno::EPERM)? };
    let p = TABLA.proceso(pid).ok_or(if TABLA.hilo(pid).is_some() { Errno::EINVAL } else { Errno::ESRCH })?;
    let sesion = yo.sesion.load(Ordering::SeqCst);
    if p.padre.load(Ordering::SeqCst) == yo.pid {
        if p.sesion.load(Ordering::SeqCst) != sesion {
            return Err(Errno::EPERM);
        }
        if p.ejecuto.load(Ordering::SeqCst) {
            return Err(Errno::EACCES);
        }
    } else if !Arc::ptr_eq(&p, yo) {
        return Err(Errno::ESRCH);
    }
    if p.sesion.load(Ordering::SeqCst) == p.pid {
        return Err(Errno::EPERM);
    }
    if grupo != p.pid && !TABLA.del_grupo(grupo).iter().any(|x| x.sesion.load(Ordering::SeqCst) == sesion) {
        return Err(Errno::EPERM);
    }
    p.grupo.store(grupo, Ordering::SeqCst);
    Ok(0)
}

fn nueva_sesion(h: &Hilo) -> Res {
    let p = &h.proceso;
    if p.sesion.load(Ordering::SeqCst) == p.pid || !TABLA.del_grupo(p.pid).is_empty() {
        return Err(Errno::EPERM);
    }
    p.sesion.store(p.pid, Ordering::SeqCst);
    p.grupo.store(p.pid, Ordering::SeqCst);
    // Se suelta sin el candado.
    let terminal = p.terminal.tomar().take();
    drop(terminal);
    Ok(i64::from(p.pid_visto))
}

/// `unshare`: deja de compartir lo que `clone` compartió.
fn separar(h: &Hilo, banderas: u64) -> Res {
    let conocidas =
        clon::HILO | clon::FS | clon::SENALES | clon::VM | clon::ARCHIVOS | clon::SEMAFOROS | clon::ESPACIOS | clon::TIEMPO;
    if banderas & !conocidas != 0 {
        return Err(Errno::EINVAL);
    }
    // Un espacio de usuario es de todo el proceso y no comparte su raíz.
    let banderas = if banderas & clon::USUARIOS != 0 { banderas | clon::HILO | clon::FS } else { banderas };
    let p = &h.proceso;
    if banderas & (clon::HILO | clon::SENALES | clon::VM) != 0 {
        // Solo se puede si ya no se comparten: quitárselos a los otros no es posible.
        let acciones = Arc::strong_count(&p.acciones.tomar());
        let memoria = h.memoria().cuantos_lo_usan();
        if p.hilos.tomar().len() > 1
            || banderas & (clon::SENALES | clon::VM) != 0 && acciones > 1
            || banderas & clon::VM != 0 && memoria > 1
        {
            return Err(Errno::EINVAL);
        }
    }
    let (credenciales, nuevos) = espacios::pedir(h, banderas)?;
    let rutas = if banderas & clon::MONTAJES != 0 {
        Some(espacios::rutas_aparte(h, &credenciales))
    } else {
        (banderas & clon::FS != 0).then(|| h.rutas().copiar())
    };
    *h.credenciales.tomar() = credenciales;
    // Lo que tenía se suelta sin el candado.
    let viejos = core::mem::replace(&mut *h.datos.espacios.tomar(), nuevos);
    drop(viejos);
    if let Some(r) = rutas {
        let viejas = core::mem::replace(&mut *h.rutas.tomar(), r);
        drop(viejas);
    }
    if banderas & clon::ARCHIVOS != 0 {
        fin::separar_descriptores(h);
    }
    Ok(0)
}

fn lista_robusta(h: &Hilo, tid: i32, donde: u64, largo: u64) -> Res {
    let lista = if tid == 0 {
        h.lista_robusta.load(Ordering::Relaxed)
    } else {
        let otro = TABLA.hilo(h.global(tid)?).ok_or(Errno::ESRCH)?;
        if !puede_ver(h, &otro.proceso) {
            return Err(Errno::EPERM);
        }
        otro.lista_robusta.load(Ordering::Relaxed)
    };
    usuario::escribir(largo, &LISTA_ROBUSTA)?;
    usuario::escribir(donde, &lista)?;
    Ok(0)
}

/// `kcmp(pid1, pid2, clase, a, b)`: si dos hilos comparten algo. 0 = sí; 1 y 2
/// dan un orden para acomodarlos.
fn comparar(h: &Hilo, a: &Args) -> Res {
    let hilo = |pid: u64| {
        let pid = h.global(pid as i32)?;
        TABLA.hilo(pid).or_else(|| TABLA.proceso(pid).and_then(|p| p.hilo_principal())).ok_or(Errno::ESRCH)
    };
    let (uno, dos) = (hilo(a[0])?, hilo(a[1])?);
    if !puede_ver(h, &uno.proceso) || !puede_ver(h, &dos.proceso) {
        return Err(Errno::EPERM);
    }
    let orden = match a[2] as i32 {
        // FILE, VM, FILES, FS, SIGHAND.
        0 => {
            let abierto = |x: &Hilo, fd: u64| x.descriptores().obtener(i32::try_from(fd).map_err(|_| Errno::EBADF)?);
            entre(&abierto(&uno, a[3])?, &abierto(&dos, a[4])?)
        }
        1 => entre(&uno.memoria(), &dos.memoria()),
        2 => entre(&uno.descriptores(), &dos.descriptores()),
        3 => entre(&uno.rutas(), &dos.rutas()),
        4 => {
            let acciones = |x: &Hilo| x.proceso.acciones.tomar().clone();
            entre(&acciones(&uno), &acciones(&dos))
        }
        // IO: nadie tiene un contexto propio.
        5 => Orden::Equal,
        // SYSVSEM: lo que deshacen los semáforos es de cada proceso.
        6 => entre(&uno.proceso, &dos.proceso),
        7 => return Err(Errno::EOPNOTSUPP),
        _ => return Err(Errno::EINVAL),
    };
    Ok(match orden {
        Orden::Equal => 0,
        Orden::Less => 1,
        Orden::Greater => 2,
    })
}

fn entre<T>(a: &Arc<T>, b: &Arc<T>) -> Orden {
    Arc::as_ptr(a).cmp(&Arc::as_ptr(b))
}
