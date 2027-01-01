//! Llamadas de señales.

use alloc::sync::Arc;
use core::sync::atomic::Ordering;

use biblioteca::tiempo::{Duracion, Instante};

use super::entrega::{banderas_de_pila, fijar_pila, sigreturn};
use super::{
    Accion, Conjunto, Info, a_hilo, a_proceso, codigo, con_mascara, descartar, ignorada, mascara, num, poner_mascara, relojes, sa,
    tomar,
};
use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::espera::{ev, esperar};
use crate::hilo::Hilo;
use crate::proceso::{Proceso, TABLA};
use crate::procesos::uno;
use crate::usuario;

pub fn atender(h: &Hilo, n: u64, a: &Args) -> Res {
    match n {
        13 => sigaction(h, a[0] as i32, a[1], a[2], a[3]),
        14 => sigprocmask(h, a[0] as i32, a[1], a[2], a[3]),
        15 => sigreturn(h),
        34 => pausar(h),
        36..=38 | 222..=226 => relojes::atender(h, n, a),
        62 => kill(h, a[0] as i32, a[1] as i32),
        127 => sigpending(h, a[0], a[1]),
        128 => sigtimedwait(h, a[0], a[1], a[2], a[3]),
        129 => {
            let (pid, s) = (a[0] as i32, a[1] as i32);
            if uno::es(h, pid) {
                return encolar_al_uno(h, s, a[2]);
            }
            let p = proceso_de_numero(h, pid)?;
            encolar_del_programa(h, &p, None, s, a[2])
        }
        130 => {
            con_mascara(h, a[0], a[1])?;
            pausar(h)
        }
        131 => sigaltstack(h, a[0], a[1]),
        200 => tgkill(h, None, a[0] as i32, a[1] as i32),
        219 => {
            let resto = h.reinicio.tomar().take();
            match resto {
                Some(f) => f(h),
                None => Err(Errno::EINTR),
            }
        }
        234 => tgkill(h, Some(a[0] as i32), a[1] as i32, a[2] as i32),
        297 if uno::es(h, a[0] as i32) && uno::es(h, a[1] as i32) => encolar_al_uno(h, a[2] as i32, a[3]),
        297 => {
            let t = del_grupo_de_hilos(h, a[0] as i32, a[1] as i32)?;
            encolar_del_programa(h, &t.proceso, Some(&t), a[2] as i32, a[3])
        }
        424 => pidfd_send_signal(h, a[0] as i32, a[1] as i32, a[2], a[3]),
        _ => Err(Errno::ENOSYS),
    }
}

fn sigaction(h: &Hilo, s: i32, nueva: u64, vieja: u64, largo: u64) -> Res {
    if largo != 8 || !(1..=num::MAXIMA).contains(&s) || nueva != 0 && matches!(s, num::KILL | num::STOP) {
        return Err(Errno::EINVAL);
    }
    let puesta = if nueva != 0 {
        let [manejador, banderas, restaurador, m] = usuario::leer::<[u64; 4]>(nueva)?;
        Some(Accion { manejador, banderas: banderas & sa::CONOCIDAS, restaurador, mascara: Conjunto(m).tapable() })
    } else {
        None
    };
    let tabla = h.proceso.acciones.tomar().clone();
    let antes = {
        let mut t = tabla.tomar();
        let antes = t.0[s as usize];
        if let Some(p) = puesta {
            t.0[s as usize] = p;
        }
        antes
    };
    // Dejar de atenderla tira las que esperaban.
    if puesta.is_some_and(|p| ignorada(&p, s)) {
        descartar(&h.proceso, Conjunto::de(s));
    }
    if vieja != 0 {
        usuario::escribir(vieja, &[antes.manejador, antes.banderas, antes.restaurador, antes.mascara.0])?;
    }
    Ok(0)
}

fn sigprocmask(h: &Hilo, como: i32, nueva: u64, vieja: u64, largo: u64) -> Res {
    if largo != 8 {
        return Err(Errno::EINVAL);
    }
    let actual = mascara(h);
    if nueva != 0 {
        let m = usuario::leer::<u64>(nueva)?;
        let puesta = match como {
            0 => actual.0 | m,
            1 => actual.0 & !m,
            2 => m,
            _ => return Err(Errno::EINVAL),
        };
        poner_mascara(h, Conjunto(puesta));
    }
    if vieja != 0 {
        usuario::escribir(vieja, &actual.0)?;
    }
    Ok(0)
}

/// Duerme hasta que haya una señal que atender.
fn pausar(h: &Hilo) -> Res {
    match esperar::<i64>(h, &[], None, || None) {
        Err(Errno::REINICIAR) => Err(Errno::REINICIAR_SIN_MANEJADOR),
        r => r,
    }
}

fn sigpending(h: &Hilo, dir: u64, largo: u64) -> Res {
    if largo > 8 {
        return Err(Errno::EINVAL);
    }
    let (tapadas, propias) = {
        let s = h.senales.tomar();
        (s.mascara, s.pendientes.conjunto())
    };
    let v = propias.con(h.proceso.pendientes.tomar().conjunto()).0 & tapadas.0;
    usuario::escribir_bytes(dir, &v.to_le_bytes()[..largo as usize])?;
    Ok(0)
}

fn sigtimedwait(h: &Hilo, conjunto: u64, info: u64, plazo: u64, largo: u64) -> Res {
    if largo != 8 {
        return Err(Errno::EINVAL);
    }
    let cuales = Conjunto(usuario::leer::<u64>(conjunto)?).tapable();
    let hasta = if plazo != 0 {
        let [s, ns] = usuario::leer::<[i64; 2]>(plazo)?;
        if s < 0 || !(0..1_000_000_000).contains(&ns) {
            return Err(Errno::EINVAL);
        }
        Some(Instante::ahora() + Duracion::desde_s(s as u64).suma_saturada(Duracion::desde_ns(ns as u64)))
    } else {
        None
    };
    let tomada = match tomar(h, cuales) {
        Some(i) => i,
        None => {
            // Mientras espera, las que pide quedan destapadas: así le llegan.
            let antes = mascara(h);
            h.senales_internas.tomar().mascara_real = antes;
            poner_mascara(h, Conjunto(antes.0 & !cuales.0));
            let r = esperar(h, &[(&h.proceso.llegada, ev::LECTURA)], hasta, || tomar(h, cuales).map(Ok));
            poner_mascara(h, antes);
            h.senales_internas.tomar().mascara_real = Conjunto(0);
            match r {
                Ok(i) => i,
                Err(e) => match tomar(h, cuales) {
                    Some(i) => i,
                    None => return Err(if e == Errno::ETIMEDOUT { Errno::EAGAIN } else { Errno::EINTR }),
                },
            }
        }
    };
    if info != 0 {
        usuario::escribir(info, &tomada.a_siginfo())?;
    }
    Ok(tomada.senal as i64)
}

fn sigaltstack(h: &Hilo, nueva: u64, vieja: u64) -> Res {
    let puesta = if nueva != 0 { Some(usuario::leer::<[u64; 3]>(nueva)?) } else { None };
    // SEGURIDAD: en el propio hilo, atendiendo su llamada; la referencia no sale.
    let sp = unsafe { h.propio() }.huesped.registros.rsp;
    let antes = h.senales.tomar().pila;
    if let Some([base, banderas, largo]) = puesta {
        fijar_pila(h, base, banderas as u32, largo, sp)?;
    }
    if vieja != 0 {
        usuario::escribir(vieja, &[antes.base, banderas_de_pila(&antes, sp) as u64, antes.largo])?;
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// Mandar
// ---------------------------------------------------------------------------

fn comprobar_numero(s: i32) -> Res<()> {
    if (0..=num::MAXIMA).contains(&s) { Ok(()) } else { Err(Errno::EINVAL) }
}

fn info_de(h: &Hilo, s: i32, cod: i32) -> Info {
    Info::de_proceso(s, cod, h.proceso.pid, h.credenciales().uid)
}

/// `h` puede mandarle `s` a `p`, o a su hilo `t` (`kill(2)`).
fn permitido(h: &Hilo, p: &Proceso, t: Option<&Hilo>, s: i32) -> bool {
    if p.pid == h.proceso.pid {
        return true;
    }
    // Un zombi sin hilos no recibe nada: no hay qué proteger.
    let Some(principal) = p.hilo_principal() else { return true };
    if !crate::procesos::landlock::puede_avisar(h, t.unwrap_or(&principal)) {
        return false;
    }
    let destino = principal.credenciales();
    let c = h.credenciales();
    // CAP_KILL.
    crate::procesos::espacios::puede_sobre(&c, destino.espacio.as_ref(), 5)
        || [c.euid, c.uid].iter().any(|u| *u == destino.uid || *u == destino.suid)
        || s == num::CONT && p.sesion.load(Ordering::SeqCst) == h.proceso.sesion.load(Ordering::SeqCst)
}

/// El número de un hilo también nombra a su proceso.
fn proceso_de_numero(h: &Hilo, pid: i32) -> Res<Arc<Proceso>> {
    let pid = h.global(pid)?;
    TABLA.proceso(pid).or_else(|| TABLA.hilo(pid).map(|t| t.proceso.clone())).ok_or(Errno::ESRCH)
}

fn kill(h: &Hilo, pid: i32, s: i32) -> Res {
    comprobar_numero(s)?;
    let i = info_de(h, s, codigo::USUARIO);
    if uno::es(h, pid) {
        return uno::senal(h, s);
    }
    if pid > 0 {
        let p = proceso_de_numero(h, pid)?;
        if !permitido(h, &p, None, s) {
            return Err(Errno::EPERM);
        }
        a_proceso(&p, i)?;
        return Ok(0);
    }
    let destinos = if pid == -1 {
        let mut todos = TABLA.todos();
        todos.retain(|p| h.visto(p.pid) > 1 && p.pid != h.proceso.pid);
        todos
    } else {
        let grupo = if pid == 0 { h.proceso.grupo.load(Ordering::SeqCst) } else { h.global(pid.checked_neg().ok_or(Errno::ESRCH)?)? };
        TABLA.del_grupo(grupo)
    };
    if destinos.is_empty() {
        return Err(Errno::ESRCH);
    }
    let mut mandada = false;
    let mut fallo = Errno::EPERM;
    for p in destinos {
        if permitido(h, &p, None, s) {
            match a_proceso(&p, i) {
                Ok(()) => mandada = true,
                Err(e) => fallo = e,
            }
        }
    }
    if mandada { Ok(0) } else { Err(fallo) }
}

/// El hilo `tid`, si es del proceso `tgid`.
fn del_grupo_de_hilos(h: &Hilo, tgid: i32, tid: i32) -> Res<Arc<Hilo>> {
    if tgid <= 0 || tid <= 0 {
        return Err(Errno::EINVAL);
    }
    let (tgid, tid) = (h.global(tgid)?, h.global(tid)?);
    TABLA.hilo(tid).filter(|t| t.proceso.pid == tgid).ok_or(Errno::ESRCH)
}

fn tgkill(h: &Hilo, tgid: Option<i32>, tid: i32, s: i32) -> Res {
    if uno::es(h, tid) && tgid.is_none_or(|g| uno::es(h, g)) {
        return uno::senal(h, s);
    }
    let t = match tgid {
        Some(g) => del_grupo_de_hilos(h, g, tid)?,
        None if tid <= 0 => return Err(Errno::EINVAL),
        None => TABLA.hilo(h.global(tid)?).ok_or(Errno::ESRCH)?,
    };
    comprobar_numero(s)?;
    if !permitido(h, &t.proceso, Some(&t), s) {
        return Err(Errno::EPERM);
    }
    a_hilo(&t, info_de(h, s, codigo::HILO))?;
    Ok(0)
}

/// `encolar_del_programa`, al proceso 1.
fn encolar_al_uno(h: &Hilo, s: i32, info: u64) -> Res {
    comprobar_numero(s)?;
    let i = Info::de_siginfo(&usuario::leer::<[u64; 16]>(info)?);
    if i.codigo >= 0 || i.codigo == codigo::HILO { Err(Errno::EPERM) } else { uno::senal(h, s) }
}

/// `rt_sigqueueinfo` y compañía: la señal con el `siginfo` que da el programa.
fn encolar_del_programa(h: &Hilo, p: &Arc<Proceso>, t: Option<&Arc<Hilo>>, s: i32, info: u64) -> Res {
    comprobar_numero(s)?;
    let mut i = Info::de_siginfo(&usuario::leer::<[u64; 16]>(info)?);
    i.senal = s;
    // Hacerse pasar por el núcleo, por `kill` o por `tgkill` solo consigo mismo.
    if (i.codigo >= 0 || i.codigo == codigo::HILO) && p.pid != h.proceso.pid {
        return Err(Errno::EPERM);
    }
    if !permitido(h, p, t.map(|t| &**t), s) {
        return Err(Errno::EPERM);
    }
    if crate::procesos::espacios::protege(p, s, h.proceso.pid) && t.is_none_or(|t| !super::mascara(t).tiene(s)) {
        return Ok(0);
    }
    match t {
        Some(t) => a_hilo(t, i)?,
        None => a_proceso(p, i)?,
    }
    Ok(0)
}

fn pidfd_send_signal(h: &Hilo, fd: i32, s: i32, info: u64, banderas: u64) -> Res {
    // PIDFD_SIGNAL_THREAD, THREAD_GROUP o PROCESS_GROUP: a lo sumo una.
    if banderas & !7 != 0 || banderas.count_ones() > 1 {
        return Err(Errno::EINVAL);
    }
    let abierto = h.descriptores().obtener(fd)?;
    let p = crate::eventos::proceso_de(&*abierto.archivo)
        .or_else(|| crate::archivos::virtuales::proceso_de_carpeta(&*abierto.archivo))
        .ok_or(Errno::EBADF)?;
    if !TABLA.proceso(p.pid).is_some_and(|q| Arc::ptr_eq(&q, &p)) {
        return Err(Errno::ESRCH);
    }
    comprobar_numero(s)?;
    if !permitido(h, &p, None, s) {
        return Err(Errno::EPERM);
    }
    if banderas == 4 {
        let grupo = p.grupo.load(Ordering::SeqCst);
        let i = info_de(h, s, codigo::USUARIO);
        for q in TABLA.del_grupo(grupo).iter().filter(|q| permitido(h, q, None, s)) {
            a_proceso(q, i)?;
        }
        return Ok(0);
    }
    let t = if banderas == 1 { p.hilo_principal() } else { None };
    if info != 0 {
        return encolar_del_programa(h, &p, t.as_ref(), s, info);
    }
    match t {
        Some(t) => a_hilo(&t, info_de(h, s, codigo::HILO))?,
        None => a_proceso(&p, info_de(h, s, codigo::USUARIO))?,
    }
    Ok(0)
}
