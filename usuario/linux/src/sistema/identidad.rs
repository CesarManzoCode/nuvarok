//! Usuarios, grupos y capacidades de un proceso, con las reglas de Linux, y la
//! conexión con los archivos que corresponde a cada identidad.
//!
//! Los cambios valen para el hilo que llama (la biblioteca de C los repite en
//! los demás con una señal).

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use archivos::Cliente;
use archivos::protocolo::ErrorServicio;
use biblioteca as nv;
use comun::archivos::Credencial;
use nv::sinc::Mutex;

use super::Credenciales;
use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::proceso::TABLA;
use crate::procesos::espacios::{EspacioUsuario, Id, id_global, id_visto};
use crate::usuario;

/// `CAP_*`.
pub mod cap {
    pub const CHOWN: u32 = 0;
    pub const DAC_OVERRIDE: u32 = 1;
    pub const DAC_READ_SEARCH: u32 = 2;
    pub const FOWNER: u32 = 3;
    pub const FSETID: u32 = 4;
    pub const KILL: u32 = 5;
    pub const SETGID: u32 = 6;
    pub const SETUID: u32 = 7;
    pub const SETPCAP: u32 = 8;
    pub const LINUX_IMMUTABLE: u32 = 9;
    pub const NET_BIND_SERVICE: u32 = 10;
    pub const NET_ADMIN: u32 = 12;
    pub const SYS_MODULE: u32 = 16;
    pub const SYS_RAWIO: u32 = 17;
    pub const SYS_PACCT: u32 = 20;
    pub const SYS_ADMIN: u32 = 21;
    pub const SYS_BOOT: u32 = 22;
    pub const SYS_NICE: u32 = 23;
    pub const SYS_RESOURCE: u32 = 24;
    pub const SYS_TIME: u32 = 25;
    pub const MKNOD: u32 = 27;
    pub const MAC_OVERRIDE: u32 = 32;
    pub const WAKE_ALARM: u32 = 35;
    /// La mayor (`/proc/sys/kernel/cap_last_cap`).
    pub const ULTIMA: u32 = 40;
    pub const TODAS: u64 = (1 << (ULTIMA + 1)) - 1;
}

/// Índices de `Credenciales::capacidades`.
const PERMITIDAS: usize = 0;
const EFECTIVAS: usize = 1;
const HEREDABLES: usize = 2;
const LIMITE: usize = 3;
const AMBIENTE: usize = 4;

/// Las que siguen a `fsuid`.
const DE_ARCHIVOS: u64 = 1 << cap::CHOWN
    | 1 << cap::DAC_OVERRIDE
    | 1 << cap::DAC_READ_SEARCH
    | 1 << cap::FOWNER
    | 1 << cap::FSETID
    | 1 << cap::LINUX_IMMUTABLE
    | 1 << cap::MKNOD
    | 1 << cap::MAC_OVERRIDE;

const SIN_CAMBIO: u32 = u32::MAX;
const MAXIMO_GRUPOS: usize = 65536;

/// Una conexión ya sacada de la del dueño; dura lo que dure esta.
struct Entrada {
    raiz: Weak<Cliente>,
    identidad: Credencial,
    cliente: Arc<Cliente>,
}

static CONEXIONES: Mutex<Vec<Entrada>> = Mutex::new(Vec::new());

/// Credenciales de la persona de la sesión.
pub fn de_la_persona() -> Arc<Credenciales> {
    let c = crate::contexto::contexto();
    let (uid, gid) = (c.persona.uid, c.persona.gid);
    let mut grupos = c.persona.grupos.clone();
    grupos.sort_unstable();
    grupos.dedup();
    Arc::new(Credenciales {
        uid,
        euid: uid,
        suid: uid,
        fsuid: uid,
        gid,
        egid: gid,
        sgid: gid,
        fsgid: gid,
        grupos,
        capacidades: [0, 0, 0, cap::TODAS, 0],
        conserva_capacidades: false,
        archivos: c.archivos.clone(),
        raiz: None,
        sudo: None,
        espacio: None,
    })
}

/// Credenciales de root con esta conexión, que da todos los permisos: en toda la
/// máquina con el super sudo, solo en la distribución con el sudo. Las que salen
/// de ella para otras identidades tienen el mismo límite.
pub fn de_raiz(dueno: &Cliente) -> Res<Arc<Credenciales>> {
    let raiz = Arc::new(dueno.crear_conexion(&Credencial::dueno_de_la_maquina(0, 0), 0).map_err(errno_de_servicio)?);
    Ok(Arc::new(Credenciales {
        uid: 0,
        euid: 0,
        suid: 0,
        fsuid: 0,
        gid: 0,
        egid: 0,
        sgid: 0,
        fsgid: 0,
        grupos: alloc::vec![0],
        capacidades: [cap::TODAS, cap::TODAS, 0, cap::TODAS, 0],
        conserva_capacidades: false,
        archivos: raiz.clone(),
        raiz: Some(raiz),
        sudo: None,
        espacio: None,
    }))
}

/// `uid` es root en el espacio de usuario de `c`.
fn es_root(c: &Credenciales, uid: u32) -> bool {
    c.espacio.as_ref().map_or(uid == 0, |e| e.visto(Id::Uid, uid) == Some(0))
}

/// Las credenciales con que queda un programa tras `exec`: con `euid` o `egid`
/// si el archivo es setuid o setgid (quien llama decide si se respetan).
pub fn con_ids(c: &Credenciales, euid: Option<u32>, egid: Option<u32>) -> Res<Arc<Credenciales>> {
    let mut n = c.clone();
    n.euid = euid.unwrap_or(n.euid);
    n.egid = egid.unwrap_or(n.egid);
    n.suid = n.euid;
    n.fsuid = n.euid;
    n.sgid = n.egid;
    n.fsgid = n.egid;
    n.conserva_capacidades = false;
    if n.euid != c.euid || n.egid != c.egid {
        n.capacidades[AMBIENTE] = 0;
    }
    let ambiente = n.capacidades[AMBIENTE];
    if es_root(&n, n.uid) || es_root(&n, n.euid) {
        n.capacidades[PERMITIDAS] = n.capacidades[HEREDABLES] | n.capacidades[LIMITE] | ambiente;
        n.capacidades[EFECTIVAS] = if es_root(&n, n.euid) { n.capacidades[PERMITIDAS] } else { ambiente };
    } else {
        n.capacidades[PERMITIDAS] = ambiente;
        n.capacidades[EFECTIVAS] = ambiente;
    }
    conectar(&mut n)?;
    Ok(Arc::new(n))
}

/// Las de quien entra en un espacio de usuario nuevo: la misma identidad, con
/// todas las capacidades sobre ese espacio y ninguna sobre lo de fuera.
pub fn en_espacio(c: &Credenciales, espacio: Arc<EspacioUsuario>) -> Res<Arc<Credenciales>> {
    let mut n = c.clone();
    n.espacio = Some(espacio);
    n.capacidades = [cap::TODAS, cap::TODAS, 0, cap::TODAS, 0];
    n.conserva_capacidades = false;
    conectar(&mut n)?;
    Ok(Arc::new(n))
}

fn errno_de_servicio(e: ErrorServicio) -> Errno {
    match e {
        ErrorServicio::Archivos { error, .. } => Errno::from(error),
        ErrorServicio::Sistema(e) => {
            nv::eprintln!("linux: no se pudo conectar con archivos para otra identidad: {} ({:?})", e.nombre(), e);
            Errno::from(e)
        }
    }
}

/// Deja `c.archivos` con la identidad de `fsuid`, `fsgid` y grupos. Sin la
/// conexión del dueño solo existe la de la persona, y solo se puede haber
/// llegado a identidades suyas.
fn conectar(c: &mut Credenciales) -> Res<()> {
    let Some(raiz) = c.raiz.clone() else { return Ok(()) };
    let todos = c.puede(cap::DAC_OVERRIDE);
    if todos && c.fsuid == 0 && c.fsgid == 0 {
        c.archivos = raiz;
        return Ok(());
    }
    let mut identidad = if todos {
        Credencial::dueno_de_la_maquina(c.fsuid, c.fsgid)
    } else {
        Credencial::nueva(c.fsuid, c.fsgid)
    };
    for g in &c.grupos {
        if !identidad.agregar_grupo(*g) {
            break;
        }
    }
    let buscar = |v: &[Entrada]| {
        v.iter()
            .find(|e| e.identidad == identidad && core::ptr::eq(e.raiz.as_ptr(), Arc::as_ptr(&raiz)))
            .map(|e| e.cliente.clone())
    };
    let hay = {
        let mut v = CONEXIONES.tomar();
        v.retain(|e| e.raiz.strong_count() != 0);
        buscar(&v)
    };
    c.archivos = match hay {
        Some(cliente) => cliente,
        None => {
            let nueva = Arc::new(raiz.crear_conexion(&identidad, 0).map_err(errno_de_servicio)?);
            let mut v = CONEXIONES.tomar();
            match buscar(&v) {
                Some(otra) => otra,
                None => {
                    v.push(Entrada { raiz: Arc::downgrade(&raiz), identidad, cliente: nueva.clone() });
                    nueva
                }
            }
        }
    };
    Ok(())
}

/// Lo que un cambio de identidad le hace a las capacidades.
fn ajustar_capacidades(antes: &Credenciales, c: &mut Credenciales) {
    let root = |uid: u32| es_root(antes, uid);
    let habia_root = root(antes.uid) || root(antes.euid) || root(antes.suid);
    let hay_root = root(c.uid) || root(c.euid) || root(c.suid);
    if habia_root && !hay_root {
        if !c.conserva_capacidades {
            c.capacidades[PERMITIDAS] = 0;
            c.capacidades[EFECTIVAS] = 0;
        }
        c.capacidades[AMBIENTE] = 0;
    }
    if root(antes.euid) && !root(c.euid) {
        c.capacidades[EFECTIVAS] = 0;
    }
    if !root(antes.euid) && root(c.euid) {
        c.capacidades[EFECTIVAS] = c.capacidades[PERMITIDAS];
    }
    if root(antes.fsuid) && !root(c.fsuid) {
        c.capacidades[EFECTIVAS] &= !DE_ARCHIVOS;
    }
    if !root(antes.fsuid) && root(c.fsuid) {
        c.capacidades[EFECTIVAS] |= c.capacidades[PERMITIDAS] & DE_ARCHIVOS;
    }
}

/// Aplica `f` sobre una copia y, si sale bien, la pone en el hilo.
fn cambiar(h: &Hilo, f: impl FnOnce(&mut Credenciales) -> Res<()>) -> Res<()> {
    let antes = h.credenciales();
    let mut c = (*antes).clone();
    f(&mut c)?;
    // Sin la conexión del dueño no se llega a los archivos como otro.
    permitido(c.raiz.is_some() || c.fsuid == antes.fsuid && c.fsgid == antes.fsgid && c.grupos == antes.grupos)?;
    ajustar_capacidades(&antes, &mut c);
    conectar(&mut c)?;
    *h.credenciales.tomar() = Arc::new(c);
    Ok(())
}

fn permitido(cond: bool) -> Res<()> {
    if cond { Ok(()) } else { Err(Errno::EPERM) }
}

fn set_uid(c: &mut Credenciales, uid: u32) -> Res<()> {
    if uid == SIN_CAMBIO {
        return Err(Errno::EINVAL);
    }
    if c.puede_en_su_espacio(cap::SETUID) {
        c.uid = uid;
        c.suid = uid;
    } else {
        permitido(uid == c.uid || uid == c.suid)?;
    }
    c.euid = uid;
    c.fsuid = uid;
    Ok(())
}

fn set_gid(c: &mut Credenciales, gid: u32) -> Res<()> {
    if gid == SIN_CAMBIO {
        return Err(Errno::EINVAL);
    }
    if c.puede_en_su_espacio(cap::SETGID) {
        c.gid = gid;
        c.sgid = gid;
    } else {
        permitido(gid == c.gid || gid == c.sgid)?;
    }
    c.egid = gid;
    c.fsgid = gid;
    Ok(())
}

/// `setreuid`/`setregid` sobre la terna (real, efectivo, guardado).
fn set_re(ids: (&mut u32, &mut u32, &mut u32), real: u32, efectivo: u32, libre: bool) -> Res<()> {
    let (r, e, s) = ids;
    let (antes_r, antes_e, antes_s) = (*r, *e, *s);
    if real != SIN_CAMBIO {
        permitido(libre || real == antes_r || real == antes_e)?;
        *r = real;
    }
    if efectivo != SIN_CAMBIO {
        permitido(libre || efectivo == antes_r || efectivo == antes_e || efectivo == antes_s)?;
        *e = efectivo;
    }
    if real != SIN_CAMBIO || efectivo != SIN_CAMBIO && efectivo != antes_r {
        *s = *e;
    }
    Ok(())
}

/// `setresuid`/`setresgid`.
fn set_res(ids: (&mut u32, &mut u32, &mut u32), nuevos: [u32; 3], libre: bool) -> Res<()> {
    let (r, e, s) = ids;
    let antes = [*r, *e, *s];
    permitido(libre || nuevos.iter().all(|n| *n == SIN_CAMBIO || antes.contains(n)))?;
    for (destino, nuevo) in [r, e, s].into_iter().zip(nuevos) {
        if nuevo != SIN_CAMBIO {
            *destino = nuevo;
        }
    }
    Ok(())
}

fn poner_tres(dirs: [u64; 3], v: [u32; 3]) -> Res {
    for (d, x) in dirs.into_iter().zip(v) {
        usuario::escribir(d, &x)?;
    }
    Ok(0)
}

pub fn atender(h: &Hilo, n: u64, a: &Args) -> Res {
    let c = h.credenciales();
    // Sin mapa todavía, en su espacio no es nadie.
    let uid = |n: u32| id_visto(c.espacio.as_ref(), Id::Uid, n);
    let gid = |n: u32| id_visto(c.espacio.as_ref(), Id::Gid, n);
    let global = |cual: Id, n: u64| match n as u32 {
        SIN_CAMBIO => Ok(SIN_CAMBIO),
        n => id_global(c.espacio.as_ref(), cual, n).ok_or(Errno::EINVAL),
    };
    let cual = if matches!(n, 105 | 113 | 117) { Id::Uid } else { Id::Gid };
    let [x, y, z] = match n {
        105 | 106 => [global(cual, a[0])?, 0, 0],
        113 | 114 => [global(cual, a[0])?, global(cual, a[1])?, 0],
        117 | 119 => [global(cual, a[0])?, global(cual, a[1])?, global(cual, a[2])?],
        122 => [global(Id::Uid, a[0]).unwrap_or(SIN_CAMBIO), 0, 0],
        123 => [global(Id::Gid, a[0]).unwrap_or(SIN_CAMBIO), 0, 0],
        _ => [0; 3],
    };
    match n {
        102 => Ok(i64::from(uid(c.uid))),
        104 => Ok(i64::from(gid(c.gid))),
        107 => Ok(i64::from(uid(c.euid))),
        108 => Ok(i64::from(gid(c.egid))),
        105 => cambiar(h, |c| set_uid(c, x)).map(|()| 0),
        106 => cambiar(h, |c| set_gid(c, x)).map(|()| 0),
        113 => cambiar(h, |c| {
            let libre = c.puede_en_su_espacio(cap::SETUID);
            set_re((&mut c.uid, &mut c.euid, &mut c.suid), x, y, libre)?;
            c.fsuid = c.euid;
            Ok(())
        })
        .map(|()| 0),
        114 => cambiar(h, |c| {
            let libre = c.puede_en_su_espacio(cap::SETGID);
            set_re((&mut c.gid, &mut c.egid, &mut c.sgid), x, y, libre)?;
            c.fsgid = c.egid;
            Ok(())
        })
        .map(|()| 0),
        117 => cambiar(h, |c| {
            let libre = c.puede_en_su_espacio(cap::SETUID);
            set_res((&mut c.uid, &mut c.euid, &mut c.suid), [x, y, z], libre)?;
            c.fsuid = c.euid;
            Ok(())
        })
        .map(|()| 0),
        119 => cambiar(h, |c| {
            let libre = c.puede_en_su_espacio(cap::SETGID);
            set_res((&mut c.gid, &mut c.egid, &mut c.sgid), [x, y, z], libre)?;
            c.fsgid = c.egid;
            Ok(())
        })
        .map(|()| 0),
        118 => poner_tres([a[0], a[1], a[2]], [c.uid, c.euid, c.suid].map(uid)),
        120 => poner_tres([a[0], a[1], a[2]], [c.gid, c.egid, c.sgid].map(gid)),
        // setfsuid y setfsgid devuelven el anterior, cambien o no.
        122 => {
            if x != SIN_CAMBIO && (c.puede_en_su_espacio(cap::SETUID) || [c.uid, c.euid, c.suid, c.fsuid].contains(&x)) {
                // Sin error posible que contar: si no se pudo, queda el anterior.
                let _ = cambiar(h, |c| {
                    c.fsuid = x;
                    Ok(())
                });
            }
            Ok(i64::from(uid(c.fsuid)))
        }
        123 => {
            if x != SIN_CAMBIO && (c.puede_en_su_espacio(cap::SETGID) || [c.gid, c.egid, c.sgid, c.fsgid].contains(&x)) {
                // Igual que `setfsuid`.
                let _ = cambiar(h, |c| {
                    c.fsgid = x;
                    Ok(())
                });
            }
            Ok(i64::from(gid(c.fsgid)))
        }
        115 => {
            let cabe = usize::try_from(a[0] as i32).map_err(|_| Errno::EINVAL)?;
            if cabe != 0 {
                if cabe < c.grupos.len() {
                    return Err(Errno::EINVAL);
                }
                for (i, g) in c.grupos.iter().enumerate() {
                    usuario::escribir(a[1].checked_add(4 * i as u64).ok_or(Errno::EFAULT)?, &gid(*g))?;
                }
            }
            Ok(c.grupos.len() as i64)
        }
        116 => {
            permitido(c.puede_en_su_espacio(cap::SETGID) && c.espacio.as_ref().is_none_or(|e| e.con_grupos()))?;
            let cuantos = usize::try_from(a[0]).ok().filter(|n| *n <= MAXIMO_GRUPOS).ok_or(Errno::EINVAL)?;
            let mut grupos = usuario::leer_lista::<u32>(a[1], cuantos)?;
            for g in &mut grupos {
                *g = id_global(c.espacio.as_ref(), Id::Gid, *g).ok_or(Errno::EINVAL)?;
            }
            grupos.sort_unstable();
            cambiar(h, |c| {
                c.grupos = grupos;
                Ok(())
            })
            .map(|()| 0)
        }
        125 => capget(h, a[0], a[1]),
        126 => capset(h, a[0], a[1]),
        _ => Err(Errno::ENOSYS),
    }
}

/// Versiones de la cabecera de `capget`: cuántos pares de 32 bits lleva cada una.
fn palabras(cabecera: u64) -> Res<usize> {
    match usuario::leer::<u32>(cabecera)? {
        0x1998_0330 => Ok(1),
        0x2007_1026 | 0x2008_0522 => Ok(2),
        _ => {
            usuario::escribir(cabecera, &0x2008_0522u32)?;
            Err(Errno::EINVAL)
        }
    }
}

fn pid_de_cabecera(cabecera: u64) -> Res<i32> {
    let pid = usuario::leer::<i32>(cabecera.checked_add(4).ok_or(Errno::EFAULT)?)?;
    if pid < 0 { Err(Errno::EINVAL) } else { Ok(pid) }
}

fn capget(h: &Hilo, cabecera: u64, datos: u64) -> Res {
    let n = match palabras(cabecera) {
        Ok(n) => n,
        // Sin datos es solo preguntar la versión.
        Err(Errno::EINVAL) if datos == 0 => return Ok(0),
        Err(e) => return Err(e),
    };
    if datos == 0 {
        return Ok(0);
    }
    let pid = pid_de_cabecera(cabecera)?;
    let capacidades = if pid == 0 || pid == h.tid_visto {
        h.credenciales().capacidades
    } else if crate::procesos::uno::es(h, pid) {
        crate::procesos::uno::CAPACIDADES
    } else {
        TABLA.hilo(h.global(pid)?).ok_or(Errno::ESRCH)?.credenciales().capacidades
    };
    let mut v = [0u32; 6];
    for i in 0..n {
        let de = |x: u64| (x >> (32 * i)) as u32;
        v[3 * i] = de(capacidades[EFECTIVAS]);
        v[3 * i + 1] = de(capacidades[PERMITIDAS]);
        v[3 * i + 2] = de(capacidades[HEREDABLES]);
    }
    for (i, x) in v.iter().take(3 * n).enumerate() {
        usuario::escribir(datos.checked_add(4 * i as u64).ok_or(Errno::EFAULT)?, x)?;
    }
    Ok(0)
}

fn capset(h: &Hilo, cabecera: u64, datos: u64) -> Res {
    let n = palabras(cabecera)?;
    let pid = pid_de_cabecera(cabecera)?;
    permitido(pid == 0 || pid == h.tid_visto)?;
    let v = usuario::leer_lista::<u32>(datos, 3 * n)?;
    let juntar = |j: usize| {
        v.chunks_exact(3).enumerate().fold(0u64, |t, (i, par)| t | u64::from(par.get(j).copied().unwrap_or(0)) << (32 * i)) & cap::TODAS
    };
    let (efectivas, permitidas, heredables) = (juntar(0), juntar(1), juntar(2));
    cambiar(h, |c| {
        let [antes_p, _, antes_h, limite, _] = c.capacidades;
        permitido(c.puede_en_su_espacio(cap::SETPCAP) || heredables & !(antes_h | antes_p) == 0)?;
        permitido(heredables & !(antes_h | limite) == 0)?;
        permitido(permitidas & !antes_p == 0)?;
        permitido(efectivas & !permitidas == 0)?;
        c.capacidades[PERMITIDAS] = permitidas;
        c.capacidades[EFECTIVAS] = efectivas;
        c.capacidades[HEREDABLES] = heredables;
        c.capacidades[AMBIENTE] &= permitidas & heredables;
        Ok(())
    })
    .map(|()| 0)
}

/// Las opciones de `prctl` que son de identidad; `None` si `opcion` no lo es.
pub fn prctl(h: &Hilo, opcion: u64, a2: u64, a3: u64) -> Option<Res> {
    /// `SECBIT_KEEP_CAPS`.
    const CONSERVAR: u64 = 1 << 4;
    let c = h.credenciales();
    let bit = |n: u64| if n <= u64::from(cap::ULTIMA) { Ok(1u64 << n) } else { Err(Errno::EINVAL) };
    let poner = |f: &dyn Fn(&mut Credenciales)| {
        cambiar(h, |c| {
            f(c);
            Ok(())
        })
        .map(|()| 0)
    };
    Some(match opcion {
        // PR_GET_KEEPCAPS, PR_SET_KEEPCAPS.
        7 => Ok(i64::from(c.conserva_capacidades)),
        8 if a2 <= 1 => poner(&|c| c.conserva_capacidades = a2 == 1),
        8 => Err(Errno::EINVAL),
        // PR_CAPBSET_READ, PR_CAPBSET_DROP.
        23 => bit(a2).map(|b| i64::from(c.capacidades[LIMITE] & b != 0)),
        24 => bit(a2).and_then(|b| {
            permitido(c.puede_en_su_espacio(cap::SETPCAP))?;
            poner(&|c| c.capacidades[LIMITE] &= !b)
        }),
        // PR_GET_SECUREBITS, PR_SET_SECUREBITS.
        27 => Ok(if c.conserva_capacidades { CONSERVAR as i64 } else { 0 }),
        28 => permitido(c.puede_en_su_espacio(cap::SETPCAP)).and_then(|()| {
            if a2 & !CONSERVAR != 0 {
                return Err(Errno::EINVAL);
            }
            poner(&|c| c.conserva_capacidades = a2 != 0)
        }),
        // PR_CAP_AMBIENT: IS_SET, RAISE, LOWER, CLEAR_ALL.
        47 => match a2 {
            1 => bit(a3).map(|b| i64::from(c.capacidades[AMBIENTE] & b != 0)),
            2 => bit(a3).and_then(|b| {
                permitido(c.capacidades[PERMITIDAS] & c.capacidades[HEREDABLES] & b != 0)?;
                poner(&|c| c.capacidades[AMBIENTE] |= b)
            }),
            3 => bit(a3).and_then(|b| poner(&|c| c.capacidades[AMBIENTE] &= !b)),
            4 => poner(&|c| c.capacidades[AMBIENTE] = 0),
            _ => Err(Errno::EINVAL),
        },
        _ => return None,
    })
}
