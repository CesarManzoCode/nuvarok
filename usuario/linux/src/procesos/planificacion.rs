//! Prioridades, afinidad y políticas de planificación, puestas en el hilo del
//! núcleo que corre cada hilo de Linux.
//!
//! El núcleo no las hereda: quien crea un hilo llama a `heredar` y quien le
//! pone un hilo del núcleo (al nacer y en `exec`), a `aplicar`.

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use biblioteca as nv;
use nv::interfaz::ClasePlanificacion;

use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::proceso::TABLA;
use crate::procesos::uno;
use crate::sistema::identidad::cap;
use crate::sistema::limite;
use crate::sistema::llamadas::procesadores;
use crate::usuario;

/// `SCHED_*`.
mod politica {
    pub const NORMAL: i32 = 0;
    pub const FIFO: i32 = 1;
    pub const ROTATIVA: i32 = 2;
    pub const LOTES: i32 = 3;
    pub const INACTIVA: i32 = 5;
    pub const PLAZO: i32 = 6;
    /// `SCHED_RESET_ON_FORK`, que va sumada a la política.
    pub const REINICIAR: i32 = 0x4000_0000;
}

/// La rebanada con que el núcleo turna a los de tiempo real rotativo.
const REBANADA_ROTATIVA_NS: i64 = 100_000_000;
const REBANADA_NORMAL_NS: i64 = 3_000_000;

/// Lo que un hilo pidió (el `nice` está en `Hilo::nice`).
#[derive(Clone, Debug, Default)]
pub struct Planificacion {
    politica: i32,
    /// De tiempo real, 1..=99.
    prioridad: i32,
    reiniciar_al_bifurcar: bool,
    /// Vacía = todos los procesadores.
    afinidad: Vec<u64>,
    /// `ioprio`: clase << 13 | nivel. El núcleo no ordena la entrada y salida.
    entrada_salida: u16,
    /// `SCHED_DEADLINE`: ejecución, plazo y periodo.
    plazos: [u64; 3],
}

impl Planificacion {
    /// La política y la prioridad de tiempo real (`/proc/<pid>/sched`).
    pub fn politica_y_prioridad(&self) -> (i32, i32) {
        (self.politica, self.prioridad)
    }
}

/// Pone en el hilo del núcleo lo que `h` tiene pedido.
pub fn aplicar(h: &Hilo) {
    let p = h.planificacion.tomar().clone();
    let nice = h.nice.load(Ordering::Relaxed);
    let Some(nucleo) = h.nucleo.tomar().clone() else { return };
    let (clase, valor) = match p.politica {
        politica::FIFO => (ClasePlanificacion::TiempoRealFifo, p.prioridad),
        politica::ROTATIVA => (ClasePlanificacion::TiempoRealRotativo, p.prioridad),
        politica::LOTES => (ClasePlanificacion::Lotes, nice),
        politica::INACTIVA => (ClasePlanificacion::Inactivo, 0),
        // Sin reparto por plazos en el núcleo: va delante de todo.
        politica::PLAZO => (ClasePlanificacion::TiempoRealFifo, 99),
        _ => (ClasePlanificacion::Normal, nice),
    };
    let mut r = nucleo.prioridad(clase, valor);
    if r.is_ok() && !p.afinidad.is_empty() {
        r = nucleo.afinidad(&p.afinidad);
    }
    if let Err(e) = r {
        // Un hilo que acaba de terminar ya no tiene a qué ponérselo.
        if !h.debe_morir() {
            nv::eprintln!("linux: no se pudo planificar el hilo {}: {} ({:?})", h.tid, e.nombre(), e);
        }
    }
}

/// Lo que un hilo o proceso nuevo recibe de quien lo creó (antes de `aplicar`).
pub fn heredar(padre: &Hilo, hijo: &Hilo) {
    let mut p = padre.planificacion.tomar().clone();
    let mut nice = padre.nice.load(Ordering::Relaxed);
    if p.reiniciar_al_bifurcar {
        if matches!(p.politica, politica::FIFO | politica::ROTATIVA | politica::PLAZO) {
            p.politica = politica::NORMAL;
            p.prioridad = 0;
            nice = 0;
        }
        nice = nice.max(0);
        p.reiniciar_al_bifurcar = false;
    }
    hijo.nice.store(nice, Ordering::Relaxed);
    *hijo.planificacion.tomar() = p;
}

/// El hilo `tid` (0 = el que llama), para cambiarlo.
fn objetivo(h: &Hilo, tid: i32) -> Res<Option<Arc<Hilo>>> {
    if tid < 0 {
        return Err(Errno::EINVAL);
    }
    if tid == 0 || tid == h.tid_visto {
        return Ok(None);
    }
    if uno::es(h, tid) {
        return Err(uno::NO_SE_CAMBIA);
    }
    TABLA.hilo(h.global(tid)?).map(Some).ok_or(Errno::ESRCH)
}

/// Lo que tiene pedido el hilo `tid` (0 = el que llama), y su `nice`.
fn lo_de(h: &Hilo, tid: i32) -> Res<(Planificacion, i32)> {
    if uno::es(h, tid) {
        return Ok((Planificacion::default(), 0));
    }
    let otro = objetivo(h, tid)?;
    let o = otro.as_deref().unwrap_or(h);
    let p = o.planificacion.tomar().clone();
    Ok((p, o.nice.load(Ordering::Relaxed)))
}

/// Puede cambiar a `o`: es suyo o tiene `CAP_SYS_NICE`.
fn puede_tocar(h: &Hilo, o: &Hilo) -> bool {
    let (yo, otro) = (h.credenciales(), o.credenciales());
    yo.euid == otro.euid || yo.euid == otro.uid || super::espacios::puede_sobre(&yo, otro.espacio.as_ref(), cap::SYS_NICE)
}

fn rlimite(o: &Hilo, cual: usize) -> u64 {
    o.proceso.limites.tomar().0.get(cual).map_or(0, |l| l.0)
}

/// Los hilos que nombran `which` y `who` de `getpriority` e `ioprio` (0 =
/// hilo, 1 = grupo de procesos, 2 = usuario).
fn nombrados(h: &Hilo, clase: u32, quien: i32) -> Res<Vec<Arc<Hilo>>> {
    let todos = |filtro: &dyn Fn(&crate::proceso::Proceso) -> bool| {
        TABLA.todos().iter().filter(|p| filtro(p)).flat_map(|p| p.hilos()).collect::<Vec<_>>()
    };
    let v = match clase {
        0 => {
            let tid = if quien == 0 { h.tid } else { h.global(quien)? };
            TABLA.hilo(tid).into_iter().collect()
        }
        1 => {
            let grupo = if quien == 0 { h.proceso.grupo.load(Ordering::Relaxed) } else { h.global(quien)? };
            todos(&|p| p.grupo.load(Ordering::Relaxed) == grupo)
        }
        2 => {
            let uid = match quien {
                0 => h.credenciales().uid,
                n => super::espacios::uid_global(h, n as u32).map_err(|_| Errno::ESRCH)?,
            };
            let mut v = todos(&|_| true);
            v.retain(|o| o.credenciales().uid == uid);
            v
        }
        _ => return Err(Errno::EINVAL),
    };
    if v.is_empty() { Err(Errno::ESRCH) } else { Ok(v) }
}

/// Si puede dejar a `o` con ese `nice`.
fn permiso_nice(h: &Hilo, o: &Hilo, nice: i32) -> Res<()> {
    if !puede_tocar(h, o) {
        return Err(Errno::EPERM);
    }
    if nice < o.nice.load(Ordering::Relaxed)
        && (20 - nice) as u64 > rlimite(o, limite::NICE)
        && !h.credenciales().puede(cap::SYS_NICE)
    {
        return Err(Errno::EACCES);
    }
    Ok(())
}

fn setpriority(h: &Hilo, clase: u32, quien: i32, nice: i32) -> Res {
    let nice = nice.clamp(-20, 19);
    let mut r = Ok(0);
    for o in nombrados(h, clase, quien)? {
        match permiso_nice(h, &o, nice) {
            Ok(()) => {
                o.nice.store(nice, Ordering::Relaxed);
                aplicar(&o);
            }
            Err(e) => r = Err(e),
        }
    }
    r
}

/// Política y parámetros nuevos, ya leídos del programa.
struct Pedido {
    politica: i32,
    prioridad: i32,
    reiniciar: bool,
    nice: Option<i32>,
    plazos: [u64; 3],
}

fn cambiar_politica(h: &Hilo, o: &Hilo, q: Pedido) -> Res {
    let tiempo_real = matches!(q.politica, politica::FIFO | politica::ROTATIVA);
    match q.politica {
        politica::NORMAL | politica::LOTES | politica::INACTIVA | politica::PLAZO if q.prioridad == 0 => {}
        politica::FIFO | politica::ROTATIVA if (1..=99).contains(&q.prioridad) => {}
        _ => return Err(Errno::EINVAL),
    }
    let [ejecucion, plazo, periodo] = q.plazos;
    if q.politica == politica::PLAZO && !(ejecucion >= 1024 && ejecucion <= plazo && (periodo == 0 || plazo <= periodo)) {
        return Err(Errno::EINVAL);
    }
    if !puede_tocar(h, o) {
        return Err(Errno::EPERM);
    }
    if !h.credenciales().puede(cap::SYS_NICE) {
        let actual = o.planificacion.tomar().prioridad;
        if q.politica == politica::PLAZO
            || tiempo_real && q.prioridad > actual && q.prioridad as u64 > rlimite(o, limite::TIEMPO_REAL)
        {
            return Err(Errno::EPERM);
        }
    }
    if let Some(nice) = q.nice {
        permiso_nice(h, o, nice)?;
        o.nice.store(nice, Ordering::Relaxed);
    }
    {
        let mut p = o.planificacion.tomar();
        p.politica = q.politica;
        p.prioridad = q.prioridad;
        p.reiniciar_al_bifurcar = q.reiniciar;
        p.plazos = q.plazos;
    }
    aplicar(o);
    Ok(0)
}

/// `sched_setscheduler` y `sched_setparam` (sin política: la que ya tiene).
fn setscheduler(h: &Hilo, tid: i32, politica_pedida: Option<i32>, parametro: u64) -> Res {
    if parametro == 0 || tid < 0 {
        return Err(Errno::EINVAL);
    }
    let prioridad = usuario::leer::<i32>(parametro)?;
    let otro = objetivo(h, tid)?;
    let o = otro.as_deref().unwrap_or(h);
    let actual = o.planificacion.tomar().clone();
    let (politica, reiniciar) = match politica_pedida {
        Some(p) if p < 0 => return Err(Errno::EINVAL),
        Some(p) => (p & !politica::REINICIAR, p & politica::REINICIAR != 0),
        None => (actual.politica, actual.reiniciar_al_bifurcar),
    };
    // `SCHED_DEADLINE` solo se pone con `sched_setattr`.
    if politica == politica::PLAZO {
        return Err(Errno::EINVAL);
    }
    cambiar_politica(h, o, Pedido { politica, prioridad, reiniciar, nice: None, plazos: [0; 3] })
}

/// `struct sched_attr`: tamaño y política en la primera palabra, y luego
/// banderas, nice y prioridad, ejecución, plazo y periodo.
const BYTES_ATRIBUTOS: usize = 48;

fn setattr(h: &Hilo, tid: i32, dir: u64, banderas: u64) -> Res {
    if dir == 0 || banderas != 0 || tid < 0 {
        return Err(Errno::EINVAL);
    }
    let declarado = usuario::leer::<u32>(dir)? as usize;
    if declarado != 0 && !(BYTES_ATRIBUTOS..=4096).contains(&declarado) {
        usuario::escribir(dir, &(BYTES_ATRIBUTOS as u32))?;
        return Err(Errno::E2BIG);
    }
    let v = usuario::leer::<[u64; 6]>(dir)?;
    let pedida = (v[0] >> 32) as i32;
    // RESET_ON_FORK, KEEP_POLICY, KEEP_PARAMS.
    if v[1] & !0x19 != 0 {
        return Err(Errno::EINVAL);
    }
    let otro = objetivo(h, tid)?;
    let o = otro.as_deref().unwrap_or(h);
    let actual = o.planificacion.tomar().clone();
    let politica = if v[1] & 0x08 != 0 { actual.politica } else { pedida };
    let conservar = v[1] & 0x10 != 0;
    let nice = (!conservar && matches!(politica, politica::NORMAL | politica::LOTES)).then_some((v[2] as i32).clamp(-20, 19));
    let prioridad = if conservar { actual.prioridad } else { (v[2] >> 32) as i32 };
    let plazos = if conservar { actual.plazos } else { [v[3], v[4], v[5]] };
    cambiar_politica(h, o, Pedido { politica, prioridad, reiniciar: v[1] & 1 != 0, nice, plazos })
}

fn getattr(h: &Hilo, tid: i32, dir: u64, largo: u64, banderas: u64) -> Res {
    if dir == 0 || banderas != 0 || tid < 0 || !(BYTES_ATRIBUTOS as u64..=4096).contains(&largo) {
        return Err(Errno::EINVAL);
    }
    let (p, nice) = lo_de(h, tid)?;
    let v: [u64; 6] = [
        BYTES_ATRIBUTOS as u64 | (p.politica as u64) << 32,
        u64::from(p.reiniciar_al_bifurcar),
        u64::from(nice as u32) | (p.prioridad as u64) << 32,
        p.plazos[0],
        p.plazos[1],
        p.plazos[2],
    ];
    usuario::escribir(dir, &v)?;
    Ok(0)
}

/// Los procesadores de la máquina, como máscara.
fn todos_los_procesadores() -> Vec<u64> {
    let n = procesadores() as usize;
    let mut v = vec![u64::MAX; n.div_ceil(64)];
    if let Some(u) = v.last_mut()
        && n % 64 != 0
    {
        *u = (1 << (n % 64)) - 1;
    }
    v
}

fn setaffinity(h: &Hilo, tid: i32, largo: u64, dir: u64) -> Res {
    let otro = objetivo(h, tid)?;
    let o = otro.as_deref().unwrap_or(h);
    let mut mascara = todos_los_procesadores();
    // Lo que no llega cuenta como apagado; lo que sobra se ignora.
    let mut resto = usize::try_from(largo).unwrap_or(usize::MAX);
    let mut aqui = dir;
    for palabra in &mut mascara {
        let mut b = [0u8; 8];
        let n = resto.min(8);
        usuario::leer_bytes(aqui, &mut b[..n])?;
        *palabra &= u64::from_le_bytes(b);
        resto -= n;
        aqui = aqui.saturating_add(n as u64);
    }
    if !puede_tocar(h, o) {
        return Err(Errno::EPERM);
    }
    if mascara.iter().all(|p| *p == 0) {
        return Err(Errno::EINVAL);
    }
    o.planificacion.tomar().afinidad = mascara;
    aplicar(o);
    Ok(0)
}

fn getaffinity(h: &Hilo, tid: i32, largo: u64, dir: u64) -> Res {
    let mut mascara = todos_los_procesadores();
    let bytes = 8 * mascara.len();
    if largo % 8 != 0 || largo < bytes as u64 {
        return Err(Errno::EINVAL);
    }
    let pedida = lo_de(h, tid)?.0.afinidad;
    if !pedida.is_empty() {
        for (m, p) in mascara.iter_mut().zip(pedida) {
            *m &= p;
        }
    }
    for (i, palabra) in mascara.iter().enumerate() {
        usuario::escribir(dir.checked_add(8 * i as u64).ok_or(Errno::EFAULT)?, palabra)?;
    }
    Ok(bytes as i64)
}

/// `ioprio_set` e `ioprio_get`: su `which` empieza en 1.
fn ioprio(h: &Hilo, clase: u32, quien: i32, poner: Option<u32>) -> Res {
    let clase = clase.checked_sub(1).ok_or(Errno::EINVAL)?;
    if let Some(v) = poner {
        let (tipo, nivel) = (v >> 13, v & 0x1fff);
        match tipo {
            0 if nivel == 0 => {}
            1 if !h.credenciales().puede(cap::SYS_ADMIN) && !h.credenciales().puede(cap::SYS_NICE) => {
                return Err(Errno::EPERM);
            }
            1..=3 => {}
            _ => return Err(Errno::EINVAL),
        }
        for o in nombrados(h, clase, quien)? {
            if !puede_tocar(h, &o) {
                return Err(Errno::EPERM);
            }
            o.planificacion.tomar().entrada_salida = v as u16;
        }
        return Ok(0);
    }
    // La mejor de todos: la clase menor, sin contar la de «ninguna».
    let mejor = nombrados(h, clase, quien)?
        .iter()
        .map(|o| o.planificacion.tomar().entrada_salida)
        .filter(|v| *v != 0)
        .min();
    Ok(i64::from(mejor.unwrap_or(0)))
}

fn getcpu(h: &Hilo, procesador: u64, nodo: u64) -> Res {
    if procesador != 0 {
        let nucleo = h.nucleo.tomar().clone();
        let cpu = nucleo.and_then(|n| n.info_hilo().ok()).map_or(0, |i| i.cpu);
        usuario::escribir(procesador, &cpu)?;
    }
    if nodo != 0 {
        usuario::escribir(nodo, &0u32)?;
    }
    Ok(0)
}

pub fn atender(h: &Hilo, n: u64, a: &Args) -> Res {
    let tid = a[0] as i32;
    match n {
        24 => {
            // Ceder no falla de forma que le importe al programa.
            let _ = nv::llamada::hilo_ceder();
            Ok(0)
        }
        // Del 1: `nice` 0 y sin prioridad de entrada y salida; nadie lo cambia.
        140 if a[0] as u32 == 0 && uno::es(h, a[1] as i32) => Ok(20),
        141 if a[0] as u32 == 0 && uno::es(h, a[1] as i32) => Err(uno::NO_SE_CAMBIA),
        251 if a[0] as u32 == 1 && uno::es(h, a[1] as i32) => Err(uno::NO_SE_CAMBIA),
        252 if a[0] as u32 == 1 && uno::es(h, a[1] as i32) => Ok(0),
        // getpriority da 20 - nice, el mejor de los nombrados.
        140 => {
            let v = nombrados(h, a[0] as u32, a[1] as i32)?;
            Ok(v.iter().map(|o| 20 - i64::from(o.nice.load(Ordering::Relaxed))).max().unwrap_or(20))
        }
        141 => setpriority(h, a[0] as u32, a[1] as i32, a[2] as i32),
        142 => setscheduler(h, tid, None, a[1]),
        144 => setscheduler(h, tid, Some(a[1] as i32), a[2]),
        143 => {
            if a[1] == 0 || tid < 0 {
                return Err(Errno::EINVAL);
            }
            let prioridad = lo_de(h, tid)?.0.prioridad;
            usuario::escribir(a[1], &prioridad)?;
            Ok(0)
        }
        145 => {
            let p = lo_de(h, tid)?.0;
            Ok(i64::from(p.politica | if p.reiniciar_al_bifurcar { politica::REINICIAR } else { 0 }))
        }
        146 | 147 => match a[0] as i32 {
            politica::FIFO | politica::ROTATIVA => Ok(if n == 146 { 99 } else { 1 }),
            politica::NORMAL | politica::LOTES | politica::INACTIVA | politica::PLAZO => Ok(0),
            _ => Err(Errno::EINVAL),
        },
        148 => {
            let ns = match lo_de(h, tid)?.0.politica {
                politica::FIFO | politica::PLAZO => 0,
                politica::ROTATIVA => REBANADA_ROTATIVA_NS,
                _ => REBANADA_NORMAL_NS,
            };
            usuario::escribir(a[1], &[0i64, ns])?;
            Ok(0)
        }
        203 => setaffinity(h, tid, a[1], a[2]),
        204 => getaffinity(h, tid, a[1], a[2]),
        251 => ioprio(h, a[0] as u32, a[1] as i32, Some(a[2] as u32)),
        252 => ioprio(h, a[0] as u32, a[1] as i32, None),
        309 => getcpu(h, a[0], a[1]),
        314 => setattr(h, tid, a[1], a[2]),
        315 => getattr(h, tid, a[1], a[2], a[3]),
        _ => Err(Errno::ENOSYS),
    }
}
