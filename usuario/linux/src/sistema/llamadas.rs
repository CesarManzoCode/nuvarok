//! Llamadas de tiempo, límites, identidad y máquina.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use biblioteca as nv;
use entorno::configuracion::Configuracion;
use entorno::sistema::{Estado, Sistema};
use nv::Canal;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};

use super::identidad::{self, cap};
use super::{VERSION, limite, nombre_equipo};
use crate::contexto::CONTEXTO;
use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::espera::esperar;
use crate::hilo::Hilo;
use crate::proceso::{Proceso, TABLA, Tiempos};
use crate::usuario;

const SEGUNDO: i64 = 1_000_000_000;
/// `USER_HZ`: los tics de `times`.
const NS_POR_TIC: u64 = 10_000_000;
/// Tope de descriptores (`/proc/sys/fs/nr_open`).
const MAXIMO_DESCRIPTORES: u64 = 1 << 20;

/// `CLOCK_*`.
mod reloj {
    pub const REAL: i32 = 0;
    pub const MONOTONICO: i32 = 1;
    pub const PROCESADOR_PROCESO: i32 = 2;
    pub const PROCESADOR_HILO: i32 = 3;
    pub const CRUDO: i32 = 4;
    pub const REAL_GRUESO: i32 = 5;
    pub const MONOTONICO_GRUESO: i32 = 6;
    pub const DESDE_ARRANQUE: i32 = 7;
    pub const ALARMA_REAL: i32 = 8;
    pub const ALARMA_ARRANQUE: i32 = 9;
    pub const TAI: i32 = 11;
}

/// Dominio NIS de cada distribución (`setdomainname`).
static DOMINIOS: Mutex<BTreeMap<String, Vec<u8>>> = Mutex::new(BTreeMap::new());

/// Una manija propia del canal de la sesión que elija `cual`: se pide sin
/// tener tomado el candado mientras el servicio contesta.
pub(super) fn canal_propio(cual: impl FnOnce(&entorno::Sesion) -> &Canal) -> Option<Canal> {
    let copia = {
        let sesion = CONTEXTO.obtener()?.sesion.tomar();
        cual(&sesion).duplicar_igual()
    };
    Some(Canal::desde_manija(copia.ok()?))
}

/// El valor de una clave de la configuración, si el servicio contesta.
pub(super) fn configuracion(clave: &str) -> Option<String> {
    let canal = canal_propio(|s| s.configuracion.0.canal())?;
    match Configuracion::nueva(canal).leer(clave) {
        Ok(v) => Some(v),
        Err(e) => {
            nv::eprintln!("linux: no se pudo leer «{}» de la configuración: {}", clave, e);
            None
        }
    }
}

/// Memoria, procesadores y uso de la máquina, como los da `sistema`.
pub fn estado_maquina() -> Option<Estado> {
    let canal = canal_propio(|s| s.sistema.0.canal())?;
    match Sistema::nuevo(canal).estado() {
        Ok(e) => Some(e),
        Err(e) => {
            nv::eprintln!("linux: no se pudo preguntar el estado de la máquina: {}", e);
            None
        }
    }
}

/// Cuántos procesadores hay (se pregunta una vez).
pub fn procesadores() -> u32 {
    static CUANTOS: AtomicU32 = AtomicU32::new(0);
    match CUANTOS.load(Ordering::Relaxed) {
        0 => match estado_maquina() {
            Some(e) if e.cpus != 0 => {
                CUANTOS.store(e.cpus, Ordering::Relaxed);
                e.cpus
            }
            _ => 1,
        },
        n => n,
    }
}

/// Tiempo de procesador de un hilo: el del programa es el de usuario; lo que
/// la personalidad y el núcleo hacen por él, de sistema.
pub fn tiempos_hilo(h: &Hilo) -> Tiempos {
    let nucleo = h.nucleo.tomar().clone();
    // Un hilo que ya terminó no tiene nada que contar aquí: está en `tiempos_idos`.
    let Some(i) = nucleo.and_then(|n| n.info_hilo().ok()) else { return Tiempos::default() };
    Tiempos { usuario: i.tiempo_huesped_ns, sistema: i.tiempo_usuario_ns.saturating_add(i.tiempo_nucleo_ns) }
}

fn sumar(a: Tiempos, b: Tiempos) -> Tiempos {
    Tiempos { usuario: a.usuario.saturating_add(b.usuario), sistema: a.sistema.saturating_add(b.sistema) }
}

/// El de todos sus hilos, los que viven y los que ya terminaron.
pub fn tiempos_proceso(p: &Proceso) -> Tiempos {
    let idos = *p.tiempos_idos.tomar();
    p.hilos().iter().fold(idos, |t, h| sumar(t, tiempos_hilo(h)))
}

/// Tiempo de un reloj de procesador de otro (`clock_getcpuclockid`): el número
/// es negativo y lleva el pid o tid, si es de hilo y qué cuenta.
fn leer_de_otro(h: &Hilo, id: i32) -> Res<i64> {
    let (quien, de_hilo, que) = (!(id >> 3), id & 4 != 0, id & 3);
    if que == 3 {
        return Err(Errno::EINVAL);
    }
    let t = if de_hilo {
        if quien == 0 || quien == h.tid {
            tiempos_hilo(h)
        } else {
            let otro = TABLA.hilo(quien).filter(|o| o.proceso.pid == h.proceso.pid).ok_or(Errno::EINVAL)?;
            tiempos_hilo(&otro)
        }
    } else if quien == 0 || quien == h.proceso.pid {
        tiempos_proceso(&h.proceso)
    } else {
        let otro = TABLA.proceso(quien).ok_or(Errno::EINVAL)?;
        tiempos_proceso(&otro)
    };
    let ns = if que == 1 { t.usuario } else { t.usuario.saturating_add(t.sistema) };
    Ok(i64::try_from(ns).unwrap_or(i64::MAX))
}

/// Nanosegundos del reloj `id` (`CLOCK_*` o el de procesador de otro).
pub fn leer_reloj(h: &Hilo, id: i32) -> Res<i64> {
    match id {
        reloj::REAL | reloj::REAL_GRUESO | reloj::ALARMA_REAL | reloj::TAI => Ok(nv::tiempo::pared()),
        reloj::MONOTONICO | reloj::CRUDO | reloj::MONOTONICO_GRUESO | reloj::DESDE_ARRANQUE | reloj::ALARMA_ARRANQUE => {
            Ok(nv::tiempo::monotonico())
        }
        reloj::PROCESADOR_PROCESO => leer_de_otro(h, -6),
        reloj::PROCESADOR_HILO => leer_de_otro(h, -2),
        n if n < 0 => leer_de_otro(h, n),
        _ => Err(Errno::EINVAL),
    }
}

/// `{segundos, fracción}` con `unidad` nanosegundos por paso de la fracción.
fn partir(ns: i64, unidad: i64) -> [i64; 2] {
    [ns.div_euclid(SEGUNDO), ns.rem_euclid(SEGUNDO) / unidad]
}

/// Un `struct timespec` que no puede ser negativo, en nanosegundos.
fn leer_timespec(dir: u64) -> Res<i64> {
    let [s, ns] = usuario::leer::<[i64; 2]>(dir)?;
    if s < 0 || !(0..SEGUNDO).contains(&ns) {
        return Err(Errno::EINVAL);
    }
    Ok(s.saturating_mul(SEGUNDO).saturating_add(ns))
}

/// Duerme hasta que el reloj `id` marque `meta`.
fn dormir_hasta(h: &Hilo, id: i32, meta: i64) -> Res<()> {
    loop {
        let ahora = leer_reloj(h, id)?;
        if ahora >= meta {
            return Ok(());
        }
        let falta = meta.saturating_sub(ahora) as u64;
        let trozo = match id {
            reloj::MONOTONICO => falta,
            // La hora se puede corregir mientras tanto.
            reloj::REAL | reloj::TAI | reloj::DESDE_ARRANQUE => falta.min(SEGUNDO as u64),
            // Un reloj de procesador avanza a lo más por cada uno que haya.
            _ => (falta / u64::from(procesadores())).clamp(1_000_000, 100_000_000),
        };
        let plazo = Instante::ahora().mas(Duracion::desde_ns(trozo));
        match esperar::<()>(h, &[], Some(plazo), || None) {
            Ok(()) | Err(Errno::ETIMEDOUT) => {}
            Err(e) => return Err(e),
        }
    }
}

/// Espera relativa: si una señal la corta, deja lo que falta en `resto` y en
/// el hilo para `restart_syscall`.
fn dormir_relativo(h: &Hilo, id: i32, meta: i64, resto: u64) -> Res {
    match dormir_hasta(h, id, meta) {
        Ok(()) => Ok(0),
        Err(Errno::REINICIAR) => {
            let falta = meta.saturating_sub(leer_reloj(h, id)?);
            if falta <= 0 {
                return Ok(0);
            }
            if resto != 0 {
                usuario::escribir(resto, &partir(falta, 1))?;
            }
            *h.reinicio.tomar() = Some(Box::new(move |h: &Hilo| dormir_relativo(h, id, meta, resto)));
            Err(Errno::REINICIAR_BLOQUE)
        }
        Err(e) => Err(e),
    }
}

/// `clock_nanosleep` y `nanosleep`.
fn dormir(h: &Hilo, id: i32, banderas: u64, pedido: u64, resto: u64) -> Res {
    match id {
        reloj::REAL | reloj::MONOTONICO | reloj::DESDE_ARRANQUE | reloj::TAI | reloj::PROCESADOR_PROCESO => {}
        n if n < 0 => {}
        // No hay con qué despertar a la máquina.
        reloj::ALARMA_REAL | reloj::ALARMA_ARRANQUE => return Err(Errno::EOPNOTSUPP),
        reloj::PROCESADOR_HILO | reloj::CRUDO | reloj::REAL_GRUESO | reloj::MONOTONICO_GRUESO => {
            return Err(Errno::EOPNOTSUPP);
        }
        _ => return Err(Errno::EINVAL),
    }
    let t = leer_timespec(pedido)?;
    // TIMER_ABSTIME
    if banderas & 1 != 0 {
        return match dormir_hasta(h, id, t) {
            Ok(()) => Ok(0),
            Err(Errno::REINICIAR) => Err(Errno::REINICIAR_SIN_MANEJADOR),
            Err(e) => Err(e),
        };
    }
    // Lo relativo no se mueve con la hora.
    let id = match id {
        reloj::REAL | reloj::TAI | reloj::DESDE_ARRANQUE => reloj::MONOTONICO,
        n => n,
    };
    let meta = leer_reloj(h, id)?.saturating_add(t);
    dormir_relativo(h, id, meta, resto)
}

/// `adjtimex`: se puede mirar; corregir la hora de la máquina no.
fn ajuste(dir: u64) -> Res {
    /// `ADJ_OFFSET_SS_READ`: la única forma con `modes` que solo lee.
    const SOLO_LEER: u32 = 0xa001;
    let modos = usuario::leer::<u32>(dir)?;
    if modos != 0 && modos != SOLO_LEER {
        return Err(Errno::EPERM);
    }
    let mut t = [0i64; 26];
    t[0] = i64::from(modos);
    // maxerror, esterror, constant, precision y tolerance.
    t[3] = 16_000_000;
    t[4] = 16_000_000;
    t[6] = 2;
    t[7] = 1;
    t[8] = 32_768_000;
    [t[9], t[10]] = partir(nv::tiempo::pared(), 1000);
    // tick
    t[11] = 10_000;
    usuario::escribir(dir, &t)?;
    // TIME_OK
    Ok(0)
}

fn uname(h: &Hilo, dir: u64) -> Res {
    let mundo = &h.proceso.mundo;
    let mut equipo = mundo.equipo.tomar().clone();
    if equipo.is_empty() {
        equipo = nombre_equipo();
    }
    let dominio = DOMINIOS.tomar().get(&mundo.nombre).cloned().unwrap_or_else(|| b"(none)".to_vec());
    let campos: [&[u8]; 6] =
        [b"Linux", equipo.as_bytes(), VERSION.as_bytes(), b"#1 SMP PREEMPT_DYNAMIC Nuvarok", b"x86_64", &dominio];
    let mut v = [0u8; 6 * 65];
    for (destino, campo) in v.chunks_exact_mut(65).zip(campos) {
        let n = campo.len().min(64);
        destino[..n].copy_from_slice(&campo[..n]);
    }
    usuario::escribir(dir, &v)?;
    Ok(0)
}

/// `sethostname` y `setdomainname`.
fn nombrar(h: &Hilo, dir: u64, largo: u64, dominio: bool) -> Res {
    if !h.credenciales().puede(cap::SYS_ADMIN) {
        return Err(Errno::EPERM);
    }
    let mut v = [0u8; 64];
    let destino = usize::try_from(largo).ok().and_then(|n| v.get_mut(..n)).ok_or(Errno::EINVAL)?;
    usuario::leer_bytes(dir, destino)?;
    let mundo = &h.proceso.mundo;
    if dominio {
        DOMINIOS.tomar().insert(mundo.nombre.clone(), destino.to_vec());
    } else {
        *mundo.equipo.tomar() = String::from_utf8_lossy(destino).into_owned();
    }
    Ok(0)
}

fn sysinfo(dir: u64) -> Res {
    let e = estado_maquina().unwrap_or_default();
    let segundos = (nv::tiempo::monotonico() / SEGUNDO) as u64;
    // La carga, en 1/65536: los procesadores ocupados.
    let carga = u64::from(e.uso_milesimas) * u64::from(e.cpus) * 65536 / 1000;
    let hilos: usize = TABLA.todos().iter().map(|p| p.hilos.tomar().len()).sum();
    let mut v = [0u64; 14];
    v[0] = segundos;
    v[1..4].fill(carga);
    v[4] = e.memoria_total;
    v[5] = e.memoria_libre;
    v[10] = hilos.min(u16::MAX as usize) as u64;
    // mem_unit
    v[13] = 1;
    usuario::escribir(dir, &v)?;
    Ok(0)
}

fn getrusage(h: &Hilo, quien: i32, dir: u64) -> Res {
    let (t, residente, cambios) = match quien {
        // RUSAGE_SELF, RUSAGE_CHILDREN, RUSAGE_THREAD.
        0 | 1 => {
            let t = if quien == 0 { tiempos_proceso(&h.proceso) } else { tiempos_hilo(h) };
            let nucleo = h.nucleo.tomar().clone();
            let cambios = nucleo.and_then(|n| n.info_hilo().ok()).map_or(0, |i| i.cambios_contexto);
            (t, h.memoria().cuentas()[1] / 1024, cambios)
        }
        -1 => (*h.proceso.tiempos_hijos.tomar(), 0, 0),
        _ => return Err(Errno::EINVAL),
    };
    let mut v = [0i64; 18];
    [v[0], v[1]] = partir(i64::try_from(t.usuario).unwrap_or(i64::MAX), 1000);
    [v[2], v[3]] = partir(i64::try_from(t.sistema).unwrap_or(i64::MAX), 1000);
    // ru_maxrss y ru_nvcsw.
    v[4] = residente as i64;
    v[16] = cambios as i64;
    usuario::escribir(dir, &v)?;
    Ok(0)
}

fn times(h: &Hilo, dir: u64) -> Res {
    if dir != 0 {
        let propios = tiempos_proceso(&h.proceso);
        let hijos = *h.proceso.tiempos_hijos.tomar();
        let v = [propios.usuario, propios.sistema, hijos.usuario, hijos.sistema].map(|ns| ns / NS_POR_TIC);
        usuario::escribir(dir, &v)?;
    }
    Ok(nv::tiempo::monotonico() / NS_POR_TIC as i64)
}

/// `getrlimit`, `setrlimit` y `prlimit64`: deja el límite anterior en `viejo`
/// y pone `nuevo`, los que no sean 0.
fn limites(h: &Hilo, pid: i32, cual: u64, nuevo: u64, viejo: u64) -> Res {
    let cual = usize::try_from(cual).ok().filter(|c| *c < limite::CUANTOS).ok_or(Errno::EINVAL)?;
    let pedido = match nuevo {
        0 => None,
        d => Some(usuario::leer::<[u64; 2]>(d)?),
    };
    if let Some([actual, maximo]) = pedido {
        if actual > maximo {
            return Err(Errno::EINVAL);
        }
        if cual == limite::DESCRIPTORES && maximo > MAXIMO_DESCRIPTORES {
            return Err(Errno::EPERM);
        }
    }
    let c = h.credenciales();
    let proceso = if pid == 0 || pid == h.proceso.pid {
        h.proceso.clone()
    } else {
        let p = TABLA.proceso(pid).or_else(|| TABLA.hilo(pid).map(|o| o.proceso.clone())).ok_or(Errno::ESRCH)?;
        let suyo = p.hilo_principal().is_some_and(|o| {
            let o = o.credenciales();
            [o.uid, o.euid, o.suid] == [c.uid; 3] && [o.gid, o.egid, o.sgid] == [c.gid; 3]
        });
        if !suyo && !c.puede(cap::SYS_RESOURCE) {
            return Err(Errno::EPERM);
        }
        p
    };
    let anterior = {
        let mut l = proceso.limites.tomar();
        let par = l.0.get_mut(cual).ok_or(Errno::EINVAL)?;
        let anterior = *par;
        if let Some([actual, maximo]) = pedido {
            if maximo > anterior.1 && !c.puede(cap::SYS_RESOURCE) {
                return Err(Errno::EPERM);
            }
            *par = (actual, maximo);
        }
        anterior
    };
    if viejo != 0 {
        usuario::escribir(viejo, &[anterior.0, anterior.1])?;
    }
    Ok(0)
}

fn azar(h: &Hilo, dir: u64, largo: u64, banderas: u64) -> Res {
    // GRND_NONBLOCK, GRND_RANDOM, GRND_INSECURE (las dos últimas no juntas).
    if banderas & !7 != 0 || banderas & 6 == 6 {
        return Err(Errno::EINVAL);
    }
    let largo = usize::try_from(largo).unwrap_or(usize::MAX).min(usuario::MAXIMO_TRANSFERENCIA);
    usuario::comprobar(dir, largo)?;
    let mut trozo = [0u8; 1024];
    let mut hechos = 0;
    while hechos < largo {
        let n = (largo - hechos).min(trozo.len());
        nv::llamada::azar_obtener(&mut trozo[..n])?;
        let puestos = usuario::escribir_hasta(dir + hechos as u64, &trozo[..n]);
        hechos += puestos;
        if puestos < n || h.senal_por_atender() {
            break;
        }
    }
    if hechos == 0 && largo != 0 { Err(Errno::EFAULT) } else { Ok(hechos as i64) }
}

/// Lo que solo con la capacidad `n` se llega a saber que este Linux no tiene.
fn sin_soporte(h: &Hilo, n: u32) -> Res {
    Err(if h.credenciales().puede(n) { Errno::ENOSYS } else { Errno::EPERM })
}

pub fn atender(h: &Hilo, n: u64, a: &Args) -> Res {
    match n {
        102 | 104..=108 | 113..=120 | 122 | 123 | 125 | 126 => identidad::atender(h, n, a),

        // Tiempo.
        35 => dormir(h, reloj::MONOTONICO, 0, a[0], a[1]),
        230 => dormir(h, a[0] as i32, a[1], a[2], a[3]),
        228 => {
            let t = leer_reloj(h, a[0] as i32)?;
            usuario::escribir(a[1], &partir(t, 1))?;
            Ok(0)
        }
        229 => {
            let id = a[0] as i32;
            // Que exista se sabe leyéndolo.
            leer_reloj(h, id)?;
            if a[1] != 0 {
                usuario::escribir(a[1], &[0i64, 1])?;
            }
            Ok(0)
        }
        96 => {
            if a[0] != 0 {
                usuario::escribir(a[0], &partir(nv::tiempo::pared(), 1000))?;
            }
            if a[1] != 0 {
                usuario::escribir(a[1], &[0i32, 0])?;
            }
            Ok(0)
        }
        201 => {
            let s = nv::tiempo::pared().div_euclid(SEGUNDO);
            if a[0] != 0 {
                usuario::escribir(a[0], &s)?;
            }
            Ok(s)
        }
        // Fijar la hora de la máquina no es de un programa de Linux.
        227 => {
            if a[0] as i32 != reloj::REAL {
                return Err(Errno::EINVAL);
            }
            leer_timespec(a[1])?;
            Err(Errno::EPERM)
        }
        164 => Err(Errno::EPERM),
        159 => ajuste(a[0]),
        305 => match a[0] as i32 {
            reloj::REAL => ajuste(a[1]),
            reloj::MONOTONICO..=reloj::TAI => Err(Errno::EOPNOTSUPP),
            _ => Err(Errno::EINVAL),
        },

        // La máquina y los límites.
        63 => uname(h, a[0]),
        170 => nombrar(h, a[0], a[1], false),
        171 => nombrar(h, a[0], a[1], true),
        99 => sysinfo(a[0]),
        98 => getrusage(h, a[0] as i32, a[1]),
        100 => times(h, a[0]),
        97 => limites(h, 0, a[0], 0, if a[1] == 0 { return Err(Errno::EFAULT) } else { a[1] }),
        160 => limites(h, 0, a[0], if a[1] == 0 { return Err(Errno::EFAULT) } else { a[1] }, 0),
        302 => limites(h, a[0] as i32, a[1], a[2], a[3]),
        318 => azar(h, a[0], a[1], a[2]),

        // Administración. El registro del núcleo no se abre a Linux.
        103 => match a[0] {
            0..=10 => Err(Errno::EPERM),
            _ => Err(Errno::EINVAL),
        },
        169 => super::energia::reboot(h, a[0], a[1], a[2]),
        153 => Err(Errno::EPERM),
        // pivot_root: la raíz de una distribución no se cambia.
        155 => Err(if h.credenciales().puede(cap::SYS_ADMIN) { Errno::EINVAL } else { Errno::EPERM }),
        163 => sin_soporte(h, cap::SYS_PACCT),
        167 | 168 => sin_soporte(h, cap::SYS_ADMIN),
        // iopl y ioperm: solo dejar los puertos como están.
        172 if a[0] > 3 => Err(Errno::EINVAL),
        172 if a[0] == 0 => Ok(0),
        173 if a[2] == 0 => Ok(0),
        172 | 173 => Err(Errno::EPERM),
        175 | 176 | 313 => sin_soporte(h, cap::SYS_MODULE),
        246 | 320 => sin_soporte(h, cap::SYS_BOOT),

        // sysfs, modify_ldt, _sysctl, módulos viejos, quotactl, nfsservctl,
        // getpmsg, vserver, llaves, perf, bpf y lsm: este Linux no
        // los tiene.
        _ => Err(Errno::ENOSYS),
    }
}
