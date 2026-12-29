//! Terminar hilos y procesos y recoger a los hijos (`wait4`, `waitid`).
//!
//! Un hilo solo termina por sí mismo: a los demás se les pide (`morir`) y
//! pasan por `salir_hilo` cuando sueltan lo que tenían. El último de un
//! proceso lo deja en zombi.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use super::{espacios, futex, ptrace};
use crate::archivo::o;
use crate::descriptores::Tabla;
use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::espera::{self, ev};
use crate::hilo::Hilo;
use crate::proceso::{Proceso, Situacion, TABLA, Tiempos};
use crate::senales::{self, Info, hijo, num, sa};
use crate::sistema::llamadas::{tiempos_hilo, tiempos_proceso};
use crate::usuario;

/// Quien recoge a los huérfanos sin cosechador: no hay proceso 1, se recogen solos.
const NADIE: i32 = super::uno::UNO;

/// `exit_group`: pide morir a todos los hilos del proceso. `estado` es el de
/// `wait4` (código << 8, o la señal). Vuelve: quien llama sigue hasta su salida.
pub fn terminar_proceso(h: &Hilo, estado: i32) {
    let p = &h.proceso;
    p.saliendo.tomar().get_or_insert(estado);
    // Un hilo que nazca después de esta copia ve `saliendo` (`nacer`).
    let hilos = p.hilos();
    for o in &hilos {
        o.morir.store(true, Ordering::SeqCst);
    }
    h.morir.store(true, Ordering::SeqCst);
    for o in &hilos {
        o.despertar();
    }
}

/// `exit`: termina este hilo.
pub fn terminar_hilo(h: &Hilo, estado: i32) {
    h.datos.codigo.store(estado, Ordering::SeqCst);
    h.morir.store(true, Ordering::SeqCst);
}

fn sumar(a: &mut Tiempos, b: Tiempos) {
    a.usuario = a.usuario.saturating_add(b.usuario);
    a.sistema = a.sistema.saturating_add(b.sistema);
}

/// Pasa a la cuenta del proceso lo que gastó el hilo del núcleo de `h`, que
/// está por irse.
pub fn guardar_tiempos(h: &Hilo) {
    let t = tiempos_hilo(h);
    *h.nucleo.tomar() = None;
    sumar(&mut h.proceso.tiempos_idos.tomar(), t);
}

/// Suelta la tabla de descriptores de `h` y deja `nueva`. Si nadie más la
/// tenía, se cierran todos.
pub fn cambiar_descriptores(h: &Hilo, nueva: Arc<Tabla>) {
    let vieja = core::mem::replace(&mut *h.descriptores.tomar(), nueva);
    if let Some(t) = Arc::into_inner(vieja) {
        t.cerrar_todo(h);
    }
}

/// Si `h` comparte su tabla de descriptores, sigue con una copia. No se
/// cierra nada: los mismos abiertos siguen en las dos.
pub fn separar_descriptores(h: &Hilo) {
    let mut tabla = h.descriptores.tomar();
    if Arc::strong_count(&tabla) > 1 {
        let copia = tabla.copiar();
        *tabla = copia;
    }
}

/// Todo lo que hace un hilo al irse, en su propio hilo del núcleo.
pub fn salir_hilo(h: &Arc<Hilo>) {
    let p = &h.proceso;
    let estado = p.saliendo.tomar().unwrap_or_else(|| h.datos.codigo.load(Ordering::SeqCst));
    ptrace::evento_salida(h, estado);
    // Lo último que toca de su memoria.
    futex::al_soltar_memoria(h);
    h.memoria().salir();
    h.datos.solto_memoria.store(true, Ordering::SeqCst);
    p.cambio.despertar(ev::TODOS);
    cambiar_descriptores(h, Tabla::nueva());
    ptrace::al_morir_hilo(h, estado);

    let ultimo = {
        let mut hilos = p.hilos.tomar();
        hilos.retain(|x| !Arc::ptr_eq(x, h));
        if h.tid == p.pid {
            p.datos.codigo_principal.store(estado, Ordering::SeqCst);
        }
        hilos.is_empty()
    };
    guardar_tiempos(h);
    TABLA.quitar_hilo(h.tid);
    if let Some(e) = p.espacio.as_ref().filter(|_| h.tid != p.pid && !ptrace::espera_final(h.tid)) {
        e.olvidar(h.tid);
    }
    if ultimo {
        salir_proceso(h);
    } else {
        // `exec` espera a quedarse solo.
        p.cambio.despertar(ev::TODOS);
    }
}

/// El último hilo se fue.
fn salir_proceso(h: &Hilo) {
    let p = &h.proceso;
    let estado = p.saliendo.tomar().unwrap_or_else(|| p.datos.codigo_principal.load(Ordering::SeqCst));
    p.datos.uid.store(h.credenciales().uid, Ordering::SeqCst);
    crate::eventos::al_morir(p);
    crate::archivos::candados::al_morir(p);
    let grupo = p.grupo.load(Ordering::SeqCst);
    let sesion = p.sesion.load(Ordering::SeqCst);
    let terminal = p.terminal.tomar().take();
    if let Some(t) = terminal
        && p.pid == sesion
    {
        t.al_morir_lider();
    }

    // Grupos que este proceso unía con su sesión: pueden quedar huérfanos.
    let mut grupos: Vec<i32> = Vec::new();
    let padre_de_otro_grupo = TABLA.proceso(p.padre.load(Ordering::SeqCst)).is_some_and(|x| {
        x.grupo.load(Ordering::SeqCst) != grupo && x.sesion.load(Ordering::SeqCst) == sesion
    });
    if padre_de_otro_grupo {
        grupos.push(grupo);
    }
    espacios::al_morir(p);
    *p.situacion.tomar() = Situacion::Zombi(estado);
    dejar_huerfanos(p, grupo, sesion, &mut grupos);
    for g in grupos {
        let parado = |x: &Arc<Proceso>| matches!(*x.situacion.tomar(), Situacion::Parado(_));
        if senales::grupo_huerfano(g) && TABLA.del_grupo(g).iter().any(parado) {
            for s in [num::HUP, num::CONT] {
                // Si ya no queda nadie en el grupo, no hay a quién decirle.
                let _ = senales::a_grupo(g, Info::del_sistema(s));
            }
        }
    }
    avisar_fin(p, estado);
    p.cambio.despertar(ev::TODOS);
}

/// Los hijos pasan al cosechador más cercano de su espacio de procesos o, sin
/// ninguno, al primero de él.
fn dejar_huerfanos(p: &Proceso, grupo: i32, sesion: i32, grupos: &mut Vec<i32>) {
    let hijos = TABLA.hijos_de(p.pid);
    if hijos.is_empty() {
        return;
    }
    let mut cosechador = None;
    let mut arriba = p.padre.load(Ordering::SeqCst);
    // Los padres no hacen círculos, pero cambian mientras se sube.
    for _ in 0..1024 {
        let Some(x) = TABLA.proceso(arriba).filter(|x| mismo_espacio(x, p)) else {
            break;
        };
        if x.cosechador.load(Ordering::SeqCst) && !x.es_zombi() && x.saliendo.tomar().is_none() {
            cosechador = Some(x);
            break;
        }
        arriba = x.padre.load(Ordering::SeqCst);
    }
    let cosechador = cosechador.or_else(|| {
        let primero = p.espacio.as_ref()?.primero();
        TABLA.proceso(primero).filter(|x| primero != p.pid && !x.es_zombi() && x.saliendo.tomar().is_none())
    });
    let nuevo = cosechador.as_ref().map_or(NADIE, |c| c.pid);
    for x in &hijos {
        x.padre.store(nuevo, Ordering::SeqCst);
        x.senal_salida.store(num::CHLD, Ordering::SeqCst);
        let g = x.grupo.load(Ordering::SeqCst);
        if g != grupo && x.sesion.load(Ordering::SeqCst) == sesion && !grupos.contains(&g) {
            grupos.push(g);
        }
        let senal = x.senal_muerte_padre.load(Ordering::SeqCst);
        if senal != 0 {
            // Un número que `prctl` ya comprobó; si termina a la vez, da igual.
            let _ = senales::a_proceso(x, Info::del_sistema(senal));
        }
        // Si terminó antes de cambiar de padre, su aviso fue para el que se va.
        let situacion = *x.situacion.tomar();
        if let Situacion::Zombi(estado) = situacion {
            avisar_fin(x, estado);
        }
    }
}

fn mismo_espacio(a: &Proceso, b: &Proceso) -> bool {
    match (&a.espacio, &b.espacio) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

fn partes_de(estado: i32) -> (i32, i32) {
    match estado & 0x7f {
        0 => (hijo::SALIO, estado >> 8 & 0xff),
        s => (if estado & 0x80 != 0 { hijo::VOLCADO } else { hijo::MATADO }, s),
    }
}

/// Le dice al padre que `p` terminó. Si no lo va a recoger, se va ya.
fn avisar_fin(p: &Arc<Proceso>, estado: i32) {
    let padre = TABLA.proceso(p.padre.load(Ordering::SeqCst)).filter(|x| !x.es_zombi());
    let Some(padre) = padre else {
        TABLA.recoger(p);
        return;
    };
    let senal = p.senal_salida.load(Ordering::SeqCst);
    let mut solo = false;
    if senal != 0 {
        let a = senales::accion(&padre, senal);
        solo = senal == num::CHLD && (a.manejador == 1 || a.banderas & sa::NOCLDWAIT != 0);
        if !(solo && a.manejador == 1) {
            let (codigo, valor) = partes_de(estado);
            let info = Info::de_hijo(senal, codigo, p.pid, p.datos.uid.load(Ordering::SeqCst), valor);
            // Con la cola llena le basta `hijos_cambiaron`.
            let _ = senales::a_proceso(&padre, info);
        }
    }
    if solo {
        TABLA.recoger(p);
    }
    padre.hijos_cambiaron.despertar(ev::TODOS);
}

/// Deja a `h` como único hilo de su proceso, para `exec`. `Err`: el proceso
/// está terminando, o ya lo hace otro.
pub fn quedarse_solo(h: &Hilo) -> Res<()> {
    let p = &h.proceso;
    if p.datos.ejecutando.swap(true, Ordering::SeqCst) {
        return Err(Errno::EAGAIN);
    }
    for o in p.hilos() {
        if o.tid == h.tid {
            continue;
        }
        o.morir.store(true, Ordering::SeqCst);
        o.despertar();
    }
    let solo = || (p.hilos.tomar().len() <= 1).then_some(Ok(()));
    let r = espera::esperar_con(h, &[(&p.cambio, ev::TODOS)], None, false, solo);
    if r.is_err() || p.saliendo.tomar().is_some() {
        p.datos.ejecutando.store(false, Ordering::SeqCst);
        return Err(Errno::EAGAIN);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Esperar a los hijos
// ---------------------------------------------------------------------------

mod w {
    pub const SIN_ESPERAR: u32 = 1;
    pub const PARADOS: u32 = 2;
    pub const TERMINADOS: u32 = 4;
    pub const CONTINUADOS: u32 = 8;
    pub const SIN_RECOGER: u32 = 0x0100_0000;
    pub const SOLO_MIS_HIJOS: u32 = 0x2000_0000;
    pub const TODOS: u32 = 0x4000_0000;
    pub const CLONES: u32 = 0x8000_0000;
}

enum Quien {
    Todos,
    Pid(i32),
    Grupo(i32),
}

impl Quien {
    fn es(&self, pid: i32, grupo: i32) -> bool {
        match self {
            Quien::Todos => true,
            Quien::Pid(x) => *x == pid,
            Quien::Grupo(x) => *x == grupo,
        }
    }
}

/// Lo que pasó con un hijo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Suceso {
    /// Como lo ve quien espera: recogido, el número ya no nombra a nadie.
    pid: i32,
    uid: u32,
    /// Como lo da `wait4`.
    estado: i32,
    tiempos: (u64, u64),
}

impl Suceso {
    /// `si_code` y `si_status`.
    fn partes(&self) -> (i32, i32) {
        match self.estado {
            0xffff => (hijo::CONTINUO, num::CONT),
            e if e & 0xff == 0x7f && e >> 16 != 0 || e & 0xff == 0x7f && e >> 8 & 0x80 != 0 => (hijo::ATRAPADO, e >> 8),
            e if e & 0xff == 0x7f => (hijo::PARADO, e >> 8 & 0xff),
            e => partes_de(e),
        }
    }
}

/// Una vuelta: `Ok(None)` = hay hijos, pero nada que contar.
fn mirar(h: &Hilo, quien: &Quien, opciones: u32) -> Res<Option<Suceso>> {
    let consumir = opciones & w::SIN_RECOGER == 0;
    let es = |pid: i32, grupo: i32| quien.es(pid, grupo);
    if let Some(r) = ptrace::recoger(h, &es, consumir) {
        return Ok(Some(Suceso { pid: r.visto, uid: espacios::uid_visto(h, r.uid), estado: r.estado, tiempos: (0, 0) }));
    }
    let mut hay = ptrace::hay_trazados(h, &es);
    for x in TABLA.hijos_de(h.proceso.pid) {
        let clon = x.senal_salida.load(Ordering::SeqCst) != num::CHLD;
        if !es(x.pid, x.grupo.load(Ordering::SeqCst)) || opciones & w::TODOS == 0 && clon != (opciones & w::CLONES != 0) {
            continue;
        }
        let visto = h.visto(x.pid);
        let situacion = *x.situacion.tomar();
        let uid = x.hilo_principal().map_or_else(|| x.datos.uid.load(Ordering::SeqCst), |t| t.credenciales().uid);
        let uid = espacios::uid_visto(h, uid);
        let suceso = |estado| Suceso { pid: visto, uid, estado, tiempos: (0, 0) };
        if let Situacion::Zombi(estado) = situacion {
            if opciones & w::TERMINADOS == 0 {
                hay = true;
                continue;
            }
            if consumir && !TABLA.recoger(&x) {
                // Otro hilo se lo llevó.
                continue;
            }
            let mut t = tiempos_proceso(&x);
            sumar(&mut t, *x.tiempos_hijos.tomar());
            if consumir {
                sumar(&mut h.proceso.tiempos_hijos.tomar(), t);
            }
            return Ok(Some(Suceso { tiempos: (t.usuario, t.sistema), ..suceso(estado) }));
        }
        hay = true;
        let tomar = |b: &core::sync::atomic::AtomicBool| {
            if consumir { b.swap(false, Ordering::SeqCst) } else { b.load(Ordering::SeqCst) }
        };
        if let Situacion::Parado(s) = situacion
            && opciones & w::PARADOS != 0
            && tomar(&x.parada_sin_ver)
        {
            return Ok(Some(suceso(s << 8 | 0x7f)));
        }
        if opciones & w::CONTINUADOS != 0 && situacion == Situacion::Vivo && tomar(&x.continuo_sin_ver) {
            return Ok(Some(suceso(0xffff)));
        }
    }
    if hay { Ok(None) } else { Err(Errno::ECHILD) }
}

fn esperar(h: &Hilo, quien: &Quien, opciones: u32) -> Res<Option<Suceso>> {
    if opciones & w::SIN_ESPERAR != 0 {
        return mirar(h, quien, opciones);
    }
    espera::esperar(h, &[(&h.proceso.hijos_cambiaron, ev::TODOS)], None, || mirar(h, quien, opciones).transpose())
        .map(Some)
}

/// `struct rusage` con lo que se cuenta: los tiempos.
fn escribir_uso(dir: u64, tiempos: (u64, u64)) -> Res<()> {
    if dir == 0 {
        return Ok(());
    }
    let mut v = [0u64; 18];
    for (i, ns) in [tiempos.0, tiempos.1].into_iter().enumerate() {
        v[2 * i] = ns / 1_000_000_000;
        v[2 * i + 1] = ns % 1_000_000_000 / 1000;
    }
    usuario::escribir(dir, &v)
}

/// El número que da el programa; uno que no ve no es de ningún hijo suyo.
fn nombrado(h: &Hilo, visto: i32) -> Res<i32> {
    h.global(visto).map_err(|_| Errno::ECHILD)
}

/// `wait4(pid, estado, opciones, uso)`.
pub fn wait4(h: &Hilo, a: &Args) -> Res {
    let (pid, opciones) = (a[0] as i32, a[2] as u32);
    let validas = w::SIN_ESPERAR | w::PARADOS | w::CONTINUADOS | w::SOLO_MIS_HIJOS | w::TODOS | w::CLONES;
    if opciones & !validas != 0 {
        return Err(Errno::EINVAL);
    }
    let quien = match pid {
        -1 => Quien::Todos,
        0 => Quien::Grupo(h.proceso.grupo.load(Ordering::SeqCst)),
        i32::MIN => return Err(Errno::ESRCH),
        p if p < 0 => Quien::Grupo(nombrado(h, -p)?),
        p => Quien::Pid(nombrado(h, p)?),
    };
    let Some(s) = esperar(h, &quien, opciones | w::TERMINADOS)? else {
        return Ok(0);
    };
    if a[1] != 0 {
        usuario::escribir(a[1], &s.estado)?;
    }
    escribir_uso(a[3], s.tiempos)?;
    Ok(i64::from(s.pid))
}

/// `waitid(clase, id, info, opciones, uso)`.
pub fn waitid(h: &Hilo, a: &Args) -> Res {
    let (id, mut opciones) = (a[1] as i32, a[3] as u32);
    let que = w::TERMINADOS | w::PARADOS | w::CONTINUADOS;
    let validas = que | w::SIN_ESPERAR | w::SIN_RECOGER | w::SOLO_MIS_HIJOS | w::TODOS | w::CLONES;
    if opciones & !validas != 0 || opciones & que == 0 {
        return Err(Errno::EINVAL);
    }
    let mut por_descriptor = false;
    let quien = match a[0] {
        0 => Quien::Todos,
        1 if id > 0 => Quien::Pid(nombrado(h, id)?),
        2 if id == 0 => Quien::Grupo(h.proceso.grupo.load(Ordering::SeqCst)),
        2 if id > 0 => Quien::Grupo(nombrado(h, id)?),
        3 if id >= 0 => {
            let abierto = h.descriptores().obtener(id)?;
            let p = crate::eventos::proceso_de(&*abierto.archivo).ok_or(Errno::EBADF)?;
            por_descriptor = abierto.banderas() & o::SIN_ESPERAR != 0;
            if por_descriptor {
                opciones |= w::SIN_ESPERAR;
            }
            Quien::Pid(p.pid)
        }
        _ => return Err(Errno::EINVAL),
    };
    let s = esperar(h, &quien, opciones)?;
    if s.is_none() && por_descriptor {
        return Err(Errno::EAGAIN);
    }
    escribir_uso(a[4], s.map_or((0, 0), |s| s.tiempos))?;
    if a[2] != 0 {
        let (senal, codigo, resto) = match s {
            Some(s) => {
                let (codigo, estado) = s.partes();
                (num::CHLD, codigo, [s.pid, s.uid as i32, estado])
            }
            None => (0, 0, [0; 3]),
        };
        usuario::escribir(a[2], &[senal, 0, codigo])?;
        usuario::escribir(a[2].checked_add(16).ok_or(Errno::EFAULT)?, &resto)?;
    }
    Ok(0)
}
