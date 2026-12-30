//! Entrar al programa, atender por qué salió y volver a entrar.

use alloc::boxed::Box;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca as nv;
use comun::medicion::LINUX_FALLO;
use nv::interfaz::SalidaHuesped;
use nv::medir;

use super::{carga, copia, fin, informe, planificacion, prctl, ptrace, rseq, seccomp};
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::memoria;
use crate::senales::entrega::Vectorial;
use crate::senales::{self, Info, num};
use crate::usuario;

/// Pila de cada hilo del núcleo, para atender llamadas. Solo ocupa lo que toca.
const PILA: usize = 256 * 1024;

const VECTOR_PROTECCION: u32 = 13;
const VECTOR_PAGINA: u32 = 14;

/// Las tres funciones de la página `vsyscall` y la llamada que hace cada una.
const VSYSCALL: [(u64, u64); 3] = [(0xffff_ffff_ff60_0000, 96), (0xffff_ffff_ff60_0400, 201), (0xffff_ffff_ff60_0800, 309)];

/// Con qué empieza un hilo.
#[derive(Default)]
pub struct Comienzo {
    /// Es el primero de su proceso del núcleo.
    pub primero: bool,
    /// Estado vectorial heredado; sin él, el de recién arrancado.
    pub vectorial: Option<Vectorial>,
    /// Dónde escribir su número (`CLONE_CHILD_SETTID`); 0 = en ningún lado.
    pub poner_tid: u64,
}

/// Le da a `h` un hilo del núcleo en el proceso de su memoria.
pub fn arrancar(h: &Arc<Hilo>, comienzo: Comienzo) -> Res<()> {
    let memoria = h.memoria();
    let primero = comienzo.primero;
    let hilo = h.clone();
    let nuevo = nv::hilo::crear_en(
        &memoria.proceso,
        &format!("linux {}", h.tid),
        PILA,
        primero,
        Box::new(move || {
            correr(hilo, comienzo);
            0
        }),
    )
    .map_err(|_| Errno::EAGAIN)?;
    nuevo.desprender();
    Ok(())
}

fn correr(h: Arc<Hilo>, comienzo: Comienzo) {
    copia::fijar_actual(Some(h.clone()));
    informe::acabar(&h);
    if let Err(e) = preparar(&h, comienzo) {
        nv::eprintln!("linux: no se pudo preparar el hilo {} del proceso {}: {:?}", h.tid, h.proceso.pid, e);
        // Sin el reparo no se toca la memoria del programa.
        h.limpiar_tid.store(0, Ordering::Relaxed);
        h.lista_robusta.store(0, Ordering::Relaxed);
        fin::terminar_proceso(&h, num::KILL);
    }
    if h.tid == h.proceso.pid && medir::activa() {
        // Desde su propio hilo: la nota lleva el proceso del núcleo donde corre.
        let programa = h.proceso.ejecutable.tomar().clone();
        medir::anotar(medir::nota::LINUX_PROGRAMA, h.proceso.pid as u64, programa.as_bytes());
    }
    let relevo = dar_vueltas(&h);
    copia::fijar_actual(None);
    drop(h);
    if let Some(nuevo) = relevo {
        carga::relevar(nuevo);
    }
}

fn preparar(h: &Arc<Hilo>, comienzo: Comienzo) -> Result<(), nv::Error> {
    if comienzo.primero {
        usuario::registrar_reparo()?;
    }
    // Desde aquí `despertar` lo puede sacar del programa; lo que pidieran antes
    // quedó en `mirar`.
    *h.nucleo.tomar() = Some(Arc::new(nv::Hilo::actual()?));
    planificacion::aplicar(h);
    if comienzo.poner_tid != 0 {
        // Como Linux: una dirección mala no impide que corra.
        let _ = usuario::escribir(comienzo.poner_tid, &h.tid_visto);
    }
    if let Some(mut v) = comienzo.vectorial {
        v.cargar();
    }
    Ok(())
}

/// Hasta que el hilo termina (`None`) o hace `exec` (quien sigue).
fn dar_vueltas(h: &Arc<Hilo>) -> Option<Arc<Hilo>> {
    let mut rechazos = 0;
    loop {
        while h.mirar.swap(false, Ordering::SeqCst) && !h.debe_morir() {
            rseq::al_interrumpir(h);
            senales::antes_de_volver(h);
        }
        if h.debe_morir() {
            fin::salir_hilo(h);
            return None;
        }
        let opciones = ptrace::opciones_huesped(h);
        // SEGURIDAD: en el propio hilo; la referencia acaba con la llamada.
        let salida = nv::llamada::huesped_entrar(unsafe { &mut h.propio().huesped }, opciones);
        if salida != Ok(SalidaHuesped::Llamada) {
            // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
            unsafe { h.propio() }.llamada = -1;
        }
        match salida {
            Ok(SalidaHuesped::Llamada) => {
                if let Some(nuevo) = llamada(h) {
                    return Some(nuevo);
                }
            }
            Ok(SalidaHuesped::Excepcion) => excepcion(h),
            Ok(SalidaHuesped::Aviso) => {
                // A estos hilos nadie les manda avisos: se consumen para que
                // la próxima entrada no salga otra vez por ellos.
                while let Ok(Some(_)) = nv::avisos::tomar(u64::MAX) {}
            }
            Ok(SalidaHuesped::Expulsado) => rseq::al_interrumpir(h),
            Err(e) => {
                rechazos += 1;
                rechazado(h, e, rechazos);
                continue;
            }
        }
        rechazos = 0;
    }
}

/// El núcleo no aceptó los registros (una dirección que no es canónica): es la
/// falta de protección general que daría el procesador.
fn rechazado(h: &Arc<Hilo>, e: nv::Error, veces: u32) {
    if veces > 1 {
        // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
        let r = unsafe { h.propio() }.huesped.registros;
        nv::eprintln!("linux: el núcleo no deja entrar al hilo {} del proceso {}: {:?}\n{:#x?}", h.tid, h.proceso.pid, e, r);
        fin::terminar_proceso(h, num::SEGV);
        return;
    }
    {
        // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
        let s = &mut unsafe { h.propio() }.huesped;
        (s.vector, s.codigo_error, s.direccion_fallo) = (VECTOR_PROTECCION, 0, 0);
    }
    senales::excepcion(h);
}

fn excepcion(h: &Arc<Hilo>) {
    let (vector, dir, rip) = {
        // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
        let s = &unsafe { h.propio() }.huesped;
        (s.vector, s.direccion_fallo, s.registros.rip)
    };
    if vector == VECTOR_PAGINA {
        if dir == rip
            && let Some((_, n)) = VSYSCALL.iter().find(|v| v.0 == rip)
        {
            vsyscall(h, *n);
            return;
        }
        let desde = medir::ahora();
        informe::empezar(h, informe::TRAYENDO_MEMORIA, [dir, 0]);
        let r = memoria::fallos::atender(h);
        informe::acabar(h);
        if let Some(ns) = medir::desde(desde) {
            LLAMADAS.sumar(LINUX_FALLO, ns);
        }
        if r.is_ok() {
            return;
        }
    }
    senales::excepcion(h);
}

/// Los programas viejos llaman a una dirección fija para saber la hora.
fn vsyscall(h: &Arc<Hilo>, n: u64) {
    // SEGURIDAD: en el propio hilo; la copia no comparte nada.
    let r = unsafe { h.propio() }.huesped.registros;
    let Ok(vuelta) = usuario::leer::<u64>(r.rsp) else {
        senales::forzar(h, Info::del_sistema(num::SEGV));
        return;
    };
    let v = match crate::despacho::atender(h, n, &[r.rdi, r.rsi, r.rdx, 0, 0, 0]) {
        Ok(v) => v,
        Err(Errno::EFAULT) => {
            senales::forzar(h, Info::del_sistema(num::SEGV));
            return;
        }
        Err(e) => -i64::from(e.0),
    };
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    let r = &mut unsafe { h.propio() }.huesped.registros;
    (r.rax, r.rip, r.rsp) = (v as u64, vuelta, r.rsp.wrapping_add(8));
}

/// En qué grabación se dijo ya qué programa es este: el número de la grabación y, en la
/// mitad de abajo, el del proceso.
static DICHO: AtomicU64 = AtomicU64::new(0);

/// Lo que tarda cada llamada, mientras se mide.
static LLAMADAS: medir::Tabla<{ LINUX_FALLO + 1 }> = medir::Tabla::nueva(medir::nota::LINUX);
/// Desde cuánto se anota una llamada sola.
const LARGA_NS: u64 = 5_000_000;
/// Las que solo esperan a que pase algo: poll, select, pause, nanosleep, accept,
/// wait4, rt_sigtimedwait, rt_sigsuspend, futex, clock_nanosleep, epoll_wait,
/// waitid, pselect6, ppoll, epoll_pwait, accept4 y epoll_pwait2.
const DE_ESPERAR: [i64; 17] = [7, 23, 34, 35, 43, 61, 128, 130, 202, 230, 232, 247, 270, 271, 281, 288, 441];

fn medida(h: &Hilo, n: i64, ns: u64) {
    let este = u64::from(medir::sesion()) << 32 | u64::from(h.proceso.pid as u32);
    if DICHO.load(Ordering::Relaxed) != este {
        // Ya corría cuando se empezó a medir.
        DICHO.store(este, Ordering::Relaxed);
        let programa = h.proceso.ejecutable.tomar().clone();
        medir::anotar(medir::nota::LINUX_PROGRAMA, h.proceso.pid as u64, programa.as_bytes());
    }
    LLAMADAS.sumar(usize::try_from(n).map_or(LINUX_FALLO - 1, |n| n.min(LINUX_FALLO - 1)), ns);
    if ns >= LARGA_NS && !DE_ESPERAR.contains(&n) {
        let mut nota = Vec::from((n as u32).to_le_bytes());
        nota.extend_from_slice(&(h.proceso.pid as u32).to_le_bytes());
        nota.extend_from_slice(h.proceso.ejecutable.tomar().as_bytes());
        medir::anotar(medir::nota::LINUX_LARGA, ns, &nota);
    }
}

/// Atiende un `syscall`. `Some`: hizo `exec` y sigue otro hilo del núcleo.
fn llamada(h: &Arc<Hilo>) -> Option<Arc<Hilo>> {
    {
        // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
        let p = unsafe { h.propio() };
        let r = &mut p.huesped.registros;
        // Como los deja la instrucción.
        r.rcx = r.rip;
        r.r11 = r.rflags;
        p.llamada = i64::from(r.rax as i32);
    }
    let vigilado = h.datos.vigilado.load(Ordering::Relaxed);
    if vigilado && prctl::desviada(h) {
        return None;
    }
    if !ptrace::entrada_llamada(h) || vigilado && !seccomp::deja(h) {
        return None;
    }
    let (n, a) = {
        // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
        let p = unsafe { h.propio() };
        let r = &p.huesped.registros;
        (p.llamada, [r.rdi, r.rsi, r.rdx, r.r10, r.r8, r.r9])
    };
    let desde = medir::ahora();
    informe::empezar(h, n, [a[0], a[1]]);
    let resultado = match u64::try_from(n) {
        Ok(n) => crate::despacho::atender(h, n, &a),
        Err(_) => Err(Errno::ENOSYS),
    };
    informe::acabar(h);
    if let Some(ns) = medir::desde(desde) {
        medida(h, n, ns);
    }
    let v = match resultado {
        Ok(v) => v,
        Err(carga::RELEVO) => return h.proceso.datos.relevo.tomar().take(),
        Err(e) => {
            if e == Errno::ENOSYS {
                informe::falta(h, n);
            }
            if matches!(e, Errno::REINICIAR | Errno::REINICIAR_SIEMPRE | Errno::REINICIAR_SIN_MANEJADOR | Errno::REINICIAR_BLOQUE) {
                // `antes_de_volver` decide si se repite.
                h.mirar.store(true, Ordering::SeqCst);
            }
            -i64::from(e.0)
        }
    };
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    unsafe { h.propio() }.huesped.registros.rax = v as u64;
    None
}
