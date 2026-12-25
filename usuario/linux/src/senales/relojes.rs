//! `alarm`, `setitimer` y los relojes de `timer_create`.
//!
//! Un solo temporizador del núcleo, observado por el reactor, armado al plazo
//! más próximo de todos los procesos. El tiempo de procesador no avisa: se
//! vuelve a mirar cuando como pronto podría haberse cumplido.
//! Candados: `GIRO` cubre quien cambia o revisa plazos; las señales se mandan
//! ya sin él.

use alloc::collections::BTreeSet;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use biblioteca as nv;
use nv::Temporizador;
use nv::interfaz::senales as del_objeto;
use nv::sinc::{Mutex, Una};

use super::{Info, a_proceso, codigo, enviar, num};
use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::proceso::{Proceso, TABLA};
use crate::reactor::{self, Observacion, Observador};
use crate::sistema::{RelojesProceso, limite};
use crate::usuario;

/// Un `ITIMER_*` armado: cuándo vence en su reloj y cada cuánto (0 = una vez).
#[derive(Clone, Copy, Debug, Default)]
pub struct Intervalo {
    siguiente: u64,
    periodo: u64,
}

/// Con qué se mide un plazo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Base {
    Monotono,
    Pared,
    /// Tiempo de procesador de un proceso o de un hilo.
    Procesador { id: i32, hilo: bool, solo_usuario: bool },
}

#[derive(Clone, Copy, Debug)]
enum Aviso {
    Ninguno,
    Proceso(i32),
    Hilo(i32, i32),
}

#[derive(Clone, Copy, Debug)]
struct Marcha {
    /// Con qué se mide lo armado: un plazo relativo no sigue a la hora de pared.
    base: Base,
    siguiente: u64,
    periodo: u64,
    armado: bool,
    /// Vencimientos de más desde que se sacó su última señal, y los de esa.
    desbordes: u64,
    ultimo: i32,
}

/// Un reloj de `timer_create`.
pub struct Reloj {
    id: i32,
    declarada: Base,
    /// Es de los que cuentan desde el arranque: se corre aparte en un espacio de
    /// tiempo.
    de_arranque: bool,
    aviso: Aviso,
    valor: u64,
    marcha: Mutex<Marcha>,
}

impl fmt::Debug for Reloj {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Reloj {{ id: {}, aviso: {:?} }}", self.id, self.aviso)
    }
}

/// Lo que más a menudo despierta un reloj, y cada cuánto se mira la hora de
/// pared (que puede saltar) y el tiempo de procesador.
const MINIMO_NS: u64 = 50_000;
const MIRAR_PARED_NS: u64 = 1_000_000_000;
const MINIMO_PROCESADOR_NS: u64 = 4_000_000;
/// Relojes de `timer_create` por proceso, como mucho.
const MAXIMO_RELOJES: u64 = 4096;

static GIRO: Mutex<()> = Mutex::new(());
/// Procesos con algo armado.
static ACTIVOS: Mutex<BTreeSet<i32>> = Mutex::new(BTreeSet::new());

struct Aparato {
    temporizador: Temporizador,
    _quien: Arc<dyn Observador>,
    _observacion: Observacion,
}

static APARATO: Una<Option<Aparato>> = Una::new();

struct AlVencer;

impl Observador for AlVencer {
    fn paso(&self, _senales: u32) {
        revisar();
    }
}

fn crear_aparato() -> Result<Aparato, nv::Error> {
    let temporizador = Temporizador::crear()?;
    let quien: Arc<dyn Observador> = Arc::new(AlVencer);
    let observacion = reactor::observar(temporizador.manija(), del_objeto::VENCIDO, &quien)?;
    Ok(Aparato { temporizador, _quien: quien, _observacion: observacion })
}

fn aparato() -> Option<&'static Aparato> {
    APARATO
        .obtener_o_iniciar(|| match crear_aparato() {
            Ok(a) => Some(a),
            Err(e) => {
                nv::eprintln!("linux: no hay temporizador para las señales de reloj: {} ({:?})", e.nombre(), e);
                None
            }
        })
        .as_ref()
}

/// Tiempo de usuario y de sistema de un hilo. El del programa es el de usuario;
/// lo que la personalidad y el núcleo hacen por él, el de sistema.
fn procesador_hilo(h: &Hilo) -> (u64, u64) {
    let nucleo = h.nucleo.tomar().clone();
    nucleo
        .and_then(|n| n.info_hilo().ok())
        .map_or((0, 0), |i| (i.tiempo_huesped_ns, i.tiempo_usuario_ns.saturating_add(i.tiempo_nucleo_ns)))
}

fn procesador_proceso(p: &Proceso) -> (u64, u64) {
    let idos = *p.tiempos_idos.tomar();
    p.hilos().iter().map(|h| procesador_hilo(h)).fold((idos.usuario, idos.sistema), |(u, s), (a, b)| {
        (u.saturating_add(a), s.saturating_add(b))
    })
}

/// La hora de ese reloj; `None` si aquello que medía ya no está.
fn ahora(base: Base) -> Option<u64> {
    Some(match base {
        Base::Monotono => nv::tiempo::monotonico().max(0) as u64,
        Base::Pared => nv::tiempo::pared().max(0) as u64,
        Base::Procesador { id, hilo, solo_usuario } => {
            let (u, s) = if hilo {
                procesador_hilo(&*TABLA.hilo(id)?)
            } else {
                procesador_proceso(&*TABLA.proceso(id)?)
            };
            if solo_usuario { u } else { u.saturating_add(s) }
        }
    })
}

/// Cuándo volver a mirar, en el reloj monotónico.
fn volver_a_mirar(base: Base, objetivo: u64, ahora: u64, hilos: usize) -> i64 {
    let falta = objetivo.saturating_sub(ahora);
    let espera = match base {
        Base::Monotono => falta.max(MINIMO_NS),
        Base::Pared => falta.clamp(MINIMO_NS, MIRAR_PARED_NS),
        // Con varios hilos corriendo su tiempo avanza más de prisa que el reloj.
        Base::Procesador { .. } => (falta / hilos.clamp(1, 16) as u64).max(MINIMO_PROCESADOR_NS),
    };
    nv::tiempo::monotonico().saturating_add(i64::try_from(espera).unwrap_or(i64::MAX))
}

/// El siguiente vencimiento después de `ahora` y cuántos hubo hasta él.
fn avanzar(siguiente: u64, periodo: u64, ahora: u64) -> (u64, u64) {
    let veces = (ahora - siguiente) / periodo + 1;
    (siguiente.saturating_add(periodo.saturating_mul(veces)), veces)
}

/// Una señal que toca mandar.
struct Envio {
    proceso: Arc<Proceso>,
    hilo: Option<Arc<Hilo>>,
    info: Info,
    reloj: Option<Arc<Reloj>>,
}

fn base_de_intervalo(cual: usize, pid: i32) -> Base {
    match cual {
        0 => Base::Monotono,
        _ => Base::Procesador { id: pid, hilo: false, solo_usuario: cual == 1 },
    }
}

const SENAL_DE_INTERVALO: [i32; 3] = [num::ALRM, num::VTALRM, num::PROF];

/// Vence lo que toque de un proceso y apunta el plazo más próximo. `false`: no
/// le queda nada que esperar.
fn revisar_proceso(p: &Arc<Proceso>, envios: &mut Vec<Envio>, proximo: &mut Option<i64>) -> bool {
    let (mut intervalos, propios) = {
        let r = p.relojes.tomar();
        (r.intervalos, r.propios.iter().flatten().cloned().collect::<Vec<_>>())
    };
    let hilos = p.hilos.tomar().len();
    let mut quedan = false;
    let mut apuntar = |plazo: i64| {
        quedan = true;
        *proximo = Some(proximo.map_or(plazo, |v| v.min(plazo)));
    };
    for (i, puesto) in intervalos.iter_mut().enumerate() {
        let Some(mut v) = *puesto else { continue };
        let base = base_de_intervalo(i, p.pid);
        let Some(t) = ahora(base) else { continue };
        if t >= v.siguiente {
            envios.push(Envio { proceso: p.clone(), hilo: None, info: Info::del_sistema(SENAL_DE_INTERVALO[i]), reloj: None });
            if v.periodo == 0 {
                *puesto = None;
                continue;
            }
            v.siguiente = avanzar(v.siguiente, v.periodo, t).0;
            *puesto = Some(v);
        }
        apuntar(volver_a_mirar(base, v.siguiente, t, hilos));
    }
    p.relojes.tomar().intervalos = intervalos;
    for r in propios {
        // Sin aviso no hay que despertar a nadie: se calcula al preguntar.
        if matches!(r.aviso, Aviso::Ninguno) {
            continue;
        }
        let m = *r.marcha.tomar();
        if !m.armado {
            continue;
        }
        let Some(t) = ahora(m.base) else { continue };
        let mut siguiente = m.siguiente;
        if t >= siguiente {
            let mut marcha = r.marcha.tomar();
            if m.periodo == 0 {
                marcha.armado = false;
            } else {
                let (s, veces) = avanzar(siguiente, m.periodo, t);
                marcha.siguiente = s;
                marcha.desbordes = marcha.desbordes.saturating_add(veces - 1);
                siguiente = s;
            }
            drop(marcha);
            let (senal, hilo) = match r.aviso {
                Aviso::Hilo(tid, senal) => (senal, TABLA.hilo(tid)),
                Aviso::Proceso(senal) => (senal, None),
                Aviso::Ninguno => continue,
            };
            let mut info = Info { senal, codigo: codigo::RELOJ, ..Info::default() };
            info.datos[0] = r.id as u32 as u64;
            info.datos[1] = r.valor;
            // Si el hilo al que avisaba ya no está, no hay a quién.
            if hilo.is_some() || !matches!(r.aviso, Aviso::Hilo(..)) {
                envios.push(Envio { proceso: p.clone(), hilo, info, reloj: Some(r.clone()) });
            }
            if m.periodo == 0 {
                continue;
            }
        }
        apuntar(volver_a_mirar(m.base, siguiente, t, hilos));
    }
    quedan
}

fn revisar() {
    let Some(a) = aparato() else { return };
    let mut envios = Vec::new();
    {
        let _giro = GIRO.tomar();
        let procesos: Vec<i32> = ACTIVOS.tomar().iter().copied().collect();
        let mut proximo = None;
        for pid in procesos {
            let quedan = TABLA
                .proceso(pid)
                .filter(|p| !p.es_zombi())
                .is_some_and(|p| revisar_proceso(&p, &mut envios, &mut proximo));
            if !quedan {
                ACTIVOS.tomar().remove(&pid);
            }
        }
        let r = match proximo {
            Some(plazo) => a.temporizador.armar(plazo, 0),
            None => a.temporizador.cancelar(),
        };
        if let Err(e) = r {
            nv::eprintln!("linux: no se pudo armar el temporizador de las señales: {} ({:?})", e.nombre(), e);
        }
    }
    for e in envios {
        match e.reloj {
            Some(r) => {
                // Una señal que no llega a la cola cuenta como desborde.
                if !matches!(enviar(&e.proceso, e.hilo.as_ref(), e.info), Ok(true)) {
                    let mut m = r.marcha.tomar();
                    m.desbordes = m.desbordes.saturating_add(1);
                }
            }
            // Las de `setitimer` no se encolan dos veces: no hay qué contar.
            None => {
                let _ = a_proceso(&e.proceso, e.info);
            }
        }
    }
}

/// Cambia los relojes de un proceso y vuelve a armar el temporizador.
fn cambiar<T>(p: &Proceso, f: impl FnOnce(&mut RelojesProceso) -> T) -> T {
    let r = {
        let _giro = GIRO.tomar();
        let r = f(&mut p.relojes.tomar());
        ACTIVOS.tomar().insert(p.pid);
        r
    };
    revisar();
    r
}

/// Al sacar de la cola la señal de un reloj: sus desbordes hasta ahora.
pub(super) fn al_sacar(p: &Proceso, i: &mut Info) {
    let id = i.datos[0] as u32;
    let Some(r) = p.relojes.tomar().propios.get(id as usize).and_then(Clone::clone) else { return };
    let mut m = r.marcha.tomar();
    let n = i32::try_from(m.desbordes).unwrap_or(i32::MAX);
    m.ultimo = n;
    m.desbordes = 0;
    i.datos[0] = id as u64 | (n as u32 as u64) << 32;
}

/// Quita la señal pendiente de un reloj (de todos con `None`).
fn descartar_de_reloj(p: &Proceso, id: Option<i32>) {
    let es = |i: &Info| i.codigo == codigo::RELOJ && id.is_none_or(|id| i.datos[0] as u32 == id as u32);
    p.pendientes.tomar().cola.retain(|i| !es(i));
    for h in p.hilos() {
        h.senales.tomar().pendientes.cola.retain(|i| !es(i));
    }
}

/// `execve` borra los relojes de `timer_create`; los de `setitimer` siguen.
pub fn al_ejecutar(p: &Proceso) {
    {
        let _giro = GIRO.tomar();
        p.relojes.tomar().propios.clear();
    }
    descartar_de_reloj(p, None);
}

/// Segundos y fracción (de `unidad` ns) a nanosegundos.
fn a_ns(segundos: i64, fraccion: i64, unidad: u64) -> Res<u64> {
    if segundos < 0 || fraccion < 0 || fraccion as u64 >= 1_000_000_000 / unidad {
        return Err(Errno::EINVAL);
    }
    Ok((segundos as u64).saturating_mul(1_000_000_000).saturating_add(fraccion as u64 * unidad).min(i64::MAX as u64))
}

fn de_ns(ns: u64, unidad: u64) -> [i64; 2] {
    [(ns / 1_000_000_000) as i64, (ns % 1_000_000_000 / unidad) as i64]
}

// ---------------------------------------------------------------------------
// `alarm` y `setitimer`
// ---------------------------------------------------------------------------

/// Periodo y lo que falta.
fn estado_de_intervalo(v: Option<Intervalo>, t: u64) -> (u64, u64) {
    // Armado y vencido sin revisar: falta lo mínimo, no cero.
    v.map_or((0, 0), |v| (v.periodo, v.siguiente.saturating_sub(t).max(1_000)))
}

fn poner_intervalo(h: &Hilo, cual: usize, nuevo: Option<(u64, u64)>) -> Res<(u64, u64)> {
    let pid = h.proceso.pid;
    let t = ahora(base_de_intervalo(cual, pid)).ok_or(Errno::ESRCH)?;
    let Some((periodo, valor)) = nuevo else {
        return Ok(estado_de_intervalo(h.proceso.relojes.tomar().intervalos[cual], t));
    };
    Ok(cambiar(&h.proceso, |r| {
        let antes = estado_de_intervalo(r.intervalos[cual], t);
        r.intervalos[cual] = (valor != 0).then(|| Intervalo { siguiente: t.saturating_add(valor), periodo });
        antes
    }))
}

fn escribir_itimerval(dir: u64, (periodo, falta): (u64, u64)) -> Res<()> {
    let [a, b] = de_ns(periodo, 1000);
    let [c, d] = de_ns(falta, 1000);
    usuario::escribir(dir, &[a, b, c, d])
}

fn setitimer(h: &Hilo, cual: u64, nuevo: u64, viejo: u64) -> Res {
    if cual > 2 {
        return Err(Errno::EINVAL);
    }
    // Un `itimerval` nulo desarma.
    let puesto = if nuevo != 0 {
        let [a, b, c, d] = usuario::leer::<[i64; 4]>(nuevo)?;
        (a_ns(a, b, 1000)?, a_ns(c, d, 1000)?)
    } else {
        (0, 0)
    };
    let antes = poner_intervalo(h, cual as usize, Some(puesto))?;
    if viejo != 0 {
        escribir_itimerval(viejo, antes)?;
    }
    Ok(0)
}

fn alarm(h: &Hilo, segundos: u32) -> Res {
    let (_, falta) = poner_intervalo(h, 0, Some((0, segundos as u64 * 1_000_000_000)))?;
    let mut s = falta / 1_000_000_000;
    let resto = falta % 1_000_000_000;
    // Se redondea, sin decir 0 de una que faltaba.
    if s == 0 && resto != 0 || resto >= 500_000_000 {
        s += 1;
    }
    Ok(s as i64)
}

// ---------------------------------------------------------------------------
// `timer_create` y familia
// ---------------------------------------------------------------------------

/// `clockid` a lo que mide.
fn base_de_reloj(h: &Hilo, reloj: i32) -> Res<Base> {
    let procesador = |id, hilo| Base::Procesador { id, hilo, solo_usuario: false };
    Ok(match reloj {
        0 | 11 => Base::Pared,
        1 | 7 => Base::Monotono,
        2 => procesador(h.proceso.pid, false),
        3 => procesador(h.tid, true),
        // Los `_ALARM` despiertan la máquina: CAP_WAKE_ALARM.
        8 | 9 if !h.credenciales().puede(35) => return Err(Errno::EPERM),
        8 => Base::Pared,
        9 => Base::Monotono,
        4..=6 => return Err(Errno::EOPNOTSUPP),
        // El de procesador de otro (`clock_getcpuclockid`).
        r if r < 0 && r & 3 != 3 => {
            let de_hilo = r & 4 != 0;
            let id = !(r >> 3);
            let id = match id {
                0 if de_hilo => h.tid,
                0 => h.proceso.pid,
                id => h.global(id).map_err(|_| Errno::EINVAL)?,
            };
            let existe = if de_hilo {
                TABLA.hilo(id).is_some_and(|t| t.proceso.pid == h.proceso.pid)
            } else {
                TABLA.proceso(id).is_some()
            };
            if !existe {
                return Err(Errno::EINVAL);
            }
            Base::Procesador { id, hilo: de_hilo, solo_usuario: r & 3 == 1 }
        }
        _ => return Err(Errno::EINVAL),
    })
}

fn crear(h: &Hilo, reloj: i32, evento: u64, salida: u64) -> Res {
    let declarada = base_de_reloj(h, reloj)?;
    let dado = if evento != 0 { Some(usuario::leer::<[u64; 8]>(evento)?) } else { None };
    let (aviso, valor) = match dado {
        None => (Aviso::Proceso(num::ALRM), None),
        Some(e) => {
            let (senal, modo, tid) = (e[1] as i32, (e[1] >> 32) as i32, h.proceso.global(e[2] as i32).unwrap_or(0));
            let valida = (1..=num::MAXIMA).contains(&senal);
            let aviso = match modo {
                // SIGEV_NONE.
                1 => Aviso::Ninguno,
                // SIGEV_SIGNAL y SIGEV_THREAD.
                0 | 2 if valida => Aviso::Proceso(senal),
                // SIGEV_THREAD_ID, a un hilo del mismo proceso.
                4 if valida && TABLA.hilo(tid).is_some_and(|t| t.proceso.pid == h.proceso.pid) => Aviso::Hilo(tid, senal),
                _ => return Err(Errno::EINVAL),
            };
            (aviso, Some(e[0]))
        }
    };
    let tope = h.proceso.limites.tomar().0[limite::SENALES].0.min(MAXIMO_RELOJES);
    let mut r = h.proceso.relojes.tomar();
    let id = r.propios.iter().position(Option::is_none).unwrap_or(r.propios.len());
    if id as u64 >= tope {
        return Err(Errno::EAGAIN);
    }
    if id == r.propios.len() {
        r.propios.try_reserve(1).map_err(|_| Errno::ENOMEM)?;
        r.propios.push(None);
    }
    let marcha = Marcha { base: declarada, siguiente: 0, periodo: 0, armado: false, desbordes: 0, ultimo: 0 };
    r.propios[id] = Some(Arc::new(Reloj {
        id: id as i32,
        declarada,
        de_arranque: matches!(reloj, 7 | 9),
        aviso,
        // Sin `sigevent`, el valor es el propio número.
        valor: valor.unwrap_or(id as u64),
        marcha: Mutex::new(marcha),
    }));
    drop(r);
    if let Err(e) = usuario::escribir(salida, &(id as i32)) {
        h.proceso.relojes.tomar().propios[id] = None;
        return Err(e);
    }
    Ok(0)
}

fn reloj_de(h: &Hilo, id: u64) -> Res<Arc<Reloj>> {
    let id = usize::try_from(id as i32).map_err(|_| Errno::EINVAL)?;
    h.proceso.relojes.tomar().propios.get(id).and_then(Clone::clone).ok_or(Errno::EINVAL)
}

/// Periodo y lo que falta.
fn estado_de_reloj(m: Marcha, sin_aviso: bool) -> (u64, u64) {
    let Some(t) = ahora(m.base).filter(|_| m.armado) else { return (m.periodo, 0) };
    let falta = match m.siguiente.checked_sub(t) {
        Some(f) if f > 0 => f,
        _ if m.periodo != 0 => m.periodo - (t - m.siguiente) % m.periodo,
        _ if sin_aviso => 0,
        _ => 1,
    };
    (m.periodo, falta)
}

fn escribir_itimerspec(dir: u64, (periodo, falta): (u64, u64)) -> Res<()> {
    let [a, b] = de_ns(periodo, 1);
    let [c, d] = de_ns(falta, 1);
    usuario::escribir(dir, &[a, b, c, d])
}

fn armar(h: &Hilo, id: u64, banderas: u64, nuevo: u64, viejo: u64) -> Res {
    let r = reloj_de(h, id)?;
    let [a, b, c, d] = usuario::leer::<[i64; 4]>(nuevo)?;
    let (periodo, valor) = (a_ns(a, b, 1)?, a_ns(c, d, 1)?);
    // TIMER_ABSTIME.
    let absoluto = banderas & 1 != 0;
    let base = match r.declarada {
        Base::Pared if !absoluto => Base::Monotono,
        b => b,
    };
    // La hora que dio es la de su espacio de tiempo.
    let valor = match base {
        Base::Monotono if absoluto && valor != 0 => {
            let suyo = i128::from(valor) - i128::from(crate::procesos::espacios::desfase(h, r.de_arranque));
            suyo.clamp(1, i128::from(u64::MAX)) as u64
        }
        _ => valor,
    };
    let t = ahora(base).ok_or(Errno::ESRCH)?;
    let sin_aviso = matches!(r.aviso, Aviso::Ninguno);
    let antes = *r.marcha.tomar();
    let antes = estado_de_reloj(antes, sin_aviso);
    cambiar(&h.proceso, |_| {
        let mut m = r.marcha.tomar();
        m.base = base;
        m.periodo = periodo;
        m.armado = valor != 0;
        m.siguiente = if absoluto { valor } else { t.saturating_add(valor) };
        m.desbordes = 0;
        m.ultimo = 0;
        drop(m);
        // La que hubiera pendiente era de lo que estaba armado antes.
        descartar_de_reloj(&h.proceso, Some(r.id));
    });
    if viejo != 0 {
        escribir_itimerspec(viejo, antes)?;
    }
    Ok(0)
}

pub(super) fn atender(h: &Hilo, n: u64, a: &Args) -> Res {
    match n {
        36 => {
            if a[0] > 2 {
                return Err(Errno::EINVAL);
            }
            let v = poner_intervalo(h, a[0] as usize, None)?;
            escribir_itimerval(a[1], v)?;
            Ok(0)
        }
        37 => alarm(h, a[0] as u32),
        38 => setitimer(h, a[0], a[1], a[2]),
        222 => crear(h, a[0] as i32, a[1], a[2]),
        223 => armar(h, a[0], a[1], a[2], a[3]),
        224 => {
            let r = reloj_de(h, a[0])?;
            let m = *r.marcha.tomar();
            escribir_itimerspec(a[1], estado_de_reloj(m, matches!(r.aviso, Aviso::Ninguno)))?;
            Ok(0)
        }
        225 => Ok(reloj_de(h, a[0])?.marcha.tomar().ultimo as i64),
        226 => {
            let r = reloj_de(h, a[0])?;
            {
                let _giro = GIRO.tomar();
                if let Some(puesto) = h.proceso.relojes.tomar().propios.get_mut(r.id as usize) {
                    *puesto = None;
                }
            }
            descartar_de_reloj(&h.proceso, Some(r.id));
            Ok(0)
        }
        _ => Err(Errno::ENOSYS),
    }
}
