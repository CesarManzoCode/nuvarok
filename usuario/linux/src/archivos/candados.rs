//! `flock`, los candados de `fcntl` por proceso y los de archivo abierto.
//!
//! La tabla es de la personalidad: aquí se decide quién choca con quién. De los
//! archivos del disco, además, la unión de lo bloqueado se le pide al servicio
//! `archivos` por un archivo abierto aparte, para que choque con lo que
//! bloqueen las demás sesiones.
//!
//! Los cambios de los candados de un archivo van de uno en uno (con su
//! `Candados::estado` tomado, también mientras responde el servicio).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;
use alloc::vec::Vec;

use archivos::protocolo::{candado, resolver};
use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{Duracion, Instante};

use super::reales::{Manija, RealAbierto};
use crate::archivo::Abierto;
use crate::errno::{Errno, Res};
use crate::espera::{Cola, ev, esperar};
use crate::hilo::Hilo;
use crate::proceso::Proceso;

/// `fcntl`.
const VER: u32 = 5;
const PONER: u32 = 6;
const PONER_ESPERANDO: u32 = 7;
const VER_DEL_ABIERTO: u32 = 36;
const PONER_DEL_ABIERTO: u32 = 37;
const PONER_DEL_ABIERTO_ESPERANDO: u32 = 38;

const LEER: i16 = 0;
const ESCRIBIR: i16 = 1;
const SOLTAR: i16 = 2;

/// Cada cuánto se vuelve a probar lo que tiene otra sesión, que no avisa.
const REINTENTO: Duracion = Duracion::desde_ms(50);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dueno {
    Proceso(i32),
    Abierto(usize),
}

#[derive(Clone, Copy)]
struct Tramo {
    dueno: Dueno,
    desde: u64,
    /// Incluido.
    hasta: u64,
    exclusivo: bool,
}

impl Tramo {
    fn choca(&self, otro: &Tramo) -> bool {
        self.dueno != otro.dueno
            && (self.exclusivo || otro.exclusivo)
            && self.desde <= otro.hasta
            && otro.desde <= self.hasta
    }
}

#[derive(Default)]
struct Guardado {
    tramos: Vec<Tramo>,
    /// `flock`: qué abierto y si es exclusivo.
    enteros: Vec<(usize, bool)>,
    espejo_tramos: Option<Arc<Manija>>,
    espejo_entero: Option<Arc<Manija>>,
}

struct Candados {
    estado: Mutex<Guardado>,
    cola: Cola,
}

type Identidad = (u64, u64);

static TABLA: Mutex<BTreeMap<Identidad, Arc<Candados>>> = Mutex::new(BTreeMap::new());
/// En qué archivos tiene candados de `fcntl` cada proceso.
static DE_PROCESO: Mutex<BTreeMap<i32, BTreeSet<Identidad>>> = Mutex::new(BTreeMap::new());
/// En qué archivo tiene candados propios cada abierto.
static DE_ABIERTO: Mutex<BTreeMap<usize, Identidad>> = Mutex::new(BTreeMap::new());
/// Qué proceso espera a cuál, para ver los abrazos mortales.
static ESPERAS: Mutex<BTreeMap<i32, i32>> = Mutex::new(BTreeMap::new());

fn identidad(h: &Hilo, a: &Abierto) -> Res<Identidad> {
    if let Some(r) = a.archivo.como_cualquiera().downcast_ref::<RealAbierto>() {
        return Ok(r.identidad());
    }
    let e = a.archivo.estado(h)?;
    Ok((e.aparato, e.nodo))
}

fn candados_de(id: Identidad) -> Arc<Candados> {
    TABLA
        .tomar()
        .entry(id)
        .or_insert_with(|| Arc::new(Candados { estado: Mutex::new(Guardado::default()), cola: Cola::nueva() }))
        .clone()
}

/// Quita de la tabla lo que ya no tiene nada ni a nadie mirándolo.
fn recoger(id: Identidad) {
    let fuera = {
        let mut tabla = TABLA.tomar();
        let vacio = tabla.get(&id).is_some_and(|c| {
            Arc::strong_count(c) == 1 && {
                let g = c.estado.tomar();
                g.tramos.is_empty() && g.enteros.is_empty()
            }
        });
        if vacio { tabla.remove(&id) } else { None }
    };
    drop(fuera);
}

/// Abre aparte el mismo archivo para pedir por él la unión.
fn espejo_de(a: &Abierto) -> Res<Option<Arc<Manija>>> {
    let Some(real) = a.archivo.como_cualquiera().downcast_ref::<RealAbierto>() else { return Ok(None) };
    let m = real.manija();
    let r = m.cliente.resolver(m.id, b"", resolver::ABRIR, 0).map_err(super::reales::errno)?;
    if r.manija == 0 {
        return Ok(None);
    }
    Ok(Some(Manija::nueva(m.cliente.clone(), r.manija)))
}

/// Los tramos que cubren todos los candados, exclusivos donde alguno lo es.
fn union(tramos: &[Tramo]) -> Vec<(u64, u64, bool)> {
    let mut cortes: Vec<u64> = Vec::new();
    for t in tramos {
        cortes.push(t.desde);
        if let Some(n) = t.hasta.checked_add(1) {
            cortes.push(n);
        }
    }
    cortes.sort_unstable();
    cortes.dedup();
    let mut v: Vec<(u64, u64, bool)> = Vec::new();
    for (i, &desde) in cortes.iter().enumerate() {
        let hasta = cortes.get(i + 1).map(|n| n - 1).unwrap_or(u64::MAX);
        let mut cubre = tramos.iter().filter(|t| t.desde <= desde && t.hasta >= hasta).peekable();
        if cubre.peek().is_none() {
            continue;
        }
        let exclusivo = cubre.any(|t| t.exclusivo);
        match v.last_mut() {
            Some(u) if u.2 == exclusivo && u.1.checked_add(1) == Some(desde) => u.1 = hasta,
            _ => v.push((desde, hasta, exclusivo)),
        }
    }
    v
}

/// Pide al servicio la unión nueva; `false` si choca con otra sesión.
fn reflejar(espejo: &Option<Arc<Manija>>, clase: u32, tramos: &[(u64, u64, bool)]) -> Res<bool> {
    let Some(m) = espejo else { return Ok(true) };
    if tramos.len() > candado::MAXIMO {
        return Err(Errno::ENOLCK);
    }
    match m.cliente.bloquear(m.id, clase, tramos).map_err(super::reales::errno) {
        Ok(()) => Ok(true),
        Err(Errno::EBUSY) => Ok(false),
        Err(e) => Err(e),
    }
}

/// `tramos` con lo que `n.dueno` tenía en el tramo de `n` cambiado por `n` (o
/// soltado, si no es `poner`), uniendo lo contiguo del mismo dueño.
fn aplicar(tramos: &[Tramo], n: Tramo, poner: bool) -> Vec<Tramo> {
    let mut v = Vec::with_capacity(tramos.len() + 2);
    let mut nuevo = n;
    for t in tramos {
        if t.dueno != n.dueno {
            v.push(*t);
            continue;
        }
        // Del mismo tipo y tocándose: se une con el nuevo.
        let toca = t.desde <= nuevo.hasta.saturating_add(1) && nuevo.desde <= t.hasta.saturating_add(1);
        if poner && toca && t.exclusivo == n.exclusivo {
            nuevo.desde = nuevo.desde.min(t.desde);
            nuevo.hasta = nuevo.hasta.max(t.hasta);
            continue;
        }
        if t.hasta < n.desde || t.desde > n.hasta {
            v.push(*t);
            continue;
        }
        // Lo que sobresale a cada lado se queda como estaba.
        if t.desde < n.desde {
            v.push(Tramo { hasta: n.desde - 1, ..*t });
        }
        if t.hasta > n.hasta {
            v.push(Tramo { desde: n.hasta + 1, ..*t });
        }
    }
    if poner {
        v.push(nuevo);
    }
    v
}

enum Intento {
    Hecho,
    Choca(Dueno),
    OtraSesion,
}

/// Pone o suelta un tramo de `fcntl`.
fn intentar_tramo(c: &Candados, a: &Abierto, n: Tramo, poner: bool) -> Res<Intento> {
    let mut g = c.estado.tomar();
    if poner {
        if let Some(x) = g.tramos.iter().find(|x| x.choca(&n)) {
            return Ok(Intento::Choca(x.dueno));
        }
    }
    let nuevos = aplicar(&g.tramos, n, poner);
    if g.espejo_tramos.is_none() && !nuevos.is_empty() {
        g.espejo_tramos = espejo_de(a)?;
    }
    if !reflejar(&g.espejo_tramos, candado::TRAMOS, &union(&nuevos))? {
        return Ok(Intento::OtraSesion);
    }
    g.tramos = nuevos;
    if g.tramos.is_empty() {
        g.espejo_tramos = None;
    }
    drop(g);
    c.cola.despertar(ev::TODOS);
    Ok(Intento::Hecho)
}

fn union_entera(enteros: &[(usize, bool)]) -> Vec<(u64, u64, bool)> {
    if enteros.is_empty() {
        return Vec::new();
    }
    alloc::vec![(0, u64::MAX, enteros.iter().any(|e| e.1))]
}

/// Pone (`Some(exclusivo)`) o suelta el `flock` de un abierto.
fn intentar_entero(c: &Candados, a: &Abierto, yo: usize, pedido: Option<bool>) -> Res<Intento> {
    let mut g = c.estado.tomar();
    if let Some(exclusivo) = pedido {
        if let Some(x) = g.enteros.iter().find(|x| x.0 != yo && (x.1 || exclusivo)) {
            return Ok(Intento::Choca(Dueno::Abierto(x.0)));
        }
    }
    let mut nuevos: Vec<(usize, bool)> = g.enteros.iter().filter(|x| x.0 != yo).copied().collect();
    if let Some(exclusivo) = pedido {
        nuevos.push((yo, exclusivo));
    }
    if g.espejo_entero.is_none() && !nuevos.is_empty() {
        g.espejo_entero = espejo_de(a)?;
    }
    if !reflejar(&g.espejo_entero, candado::ENTERO, &union_entera(&nuevos))? {
        return Ok(Intento::OtraSesion);
    }
    g.enteros = nuevos;
    if g.enteros.is_empty() {
        g.espejo_entero = None;
    }
    drop(g);
    c.cola.despertar(ev::TODOS);
    Ok(Intento::Hecho)
}

/// Repite `intento` hasta que salga, durmiendo entre medias.
fn esperando(
    h: &Hilo,
    c: &Candados,
    espera: bool,
    mut intento: impl FnMut() -> Res<Intento>,
    mut bloqueado_por: impl FnMut(Dueno) -> Res<()>,
) -> Res<()> {
    loop {
        let plazo = Instante::ahora().mas(REINTENTO);
        let r = esperar(h, &[(&c.cola, ev::TODOS)], Some(plazo), || match intento() {
            Ok(Intento::Hecho) => Some(Ok(())),
            Ok(Intento::Choca(d)) if espera => bloqueado_por(d).err().map(Err),
            Ok(Intento::OtraSesion) if espera => None,
            Ok(_) => Some(Err(Errno::EAGAIN)),
            Err(e) => Some(Err(e)),
        });
        // Vencido el plazo se prueba otra vez.
        if r != Err(Errno::ETIMEDOUT) {
            return r;
        }
    }
}

/// `flock`.
pub fn flock(h: &Hilo, a: &Arc<Abierto>, operacion: u32) -> Res {
    const COMPARTIDO: u32 = 1;
    const EXCLUSIVO: u32 = 2;
    const SIN_ESPERAR: u32 = 4;
    const QUITAR: u32 = 8;
    if a.banderas() & crate::archivo::o::RUTA != 0 {
        return Err(Errno::EBADF);
    }
    let pedido = match operacion & !SIN_ESPERAR {
        COMPARTIDO => Some(false),
        EXCLUSIVO => Some(true),
        QUITAR => None,
        _ => return Err(Errno::EINVAL),
    };
    let id = identidad(h, a)?;
    let yo = Arc::as_ptr(a) as usize;
    let c = candados_de(id);
    let r = esperando(h, &c, operacion & SIN_ESPERAR == 0, || intentar_entero(&c, a, yo, pedido), |_| Ok(()));
    if r.is_ok() && pedido.is_some() {
        DE_ABIERTO.tomar().insert(yo, id);
    }
    drop(c);
    recoger(id);
    r.map(|()| 0)
}

/// `struct flock` en la memoria del programa.
#[derive(Clone, Copy)]
struct Pedido {
    tipo: i16,
    desde: u64,
    hasta: u64,
    pid: i32,
}

fn leer_pedido(h: &Hilo, a: &Abierto, dir: u64) -> Res<Pedido> {
    let crudo: [u64; 4] = crate::usuario::leer(dir)?;
    let tipo = crudo[0] as u16 as i16;
    let origen = (crudo[0] >> 16) as u16;
    let (inicio, largo) = (crudo[1] as i64, crudo[2] as i64);
    let base = match origen {
        0 => 0,
        1 => i64::try_from(*a.posicion.tomar()).map_err(|_| Errno::EOVERFLOW)?,
        2 => i64::try_from(a.archivo.estado(h)?.tamano).map_err(|_| Errno::EOVERFLOW)?,
        _ => return Err(Errno::EINVAL),
    };
    let inicio = base.checked_add(inicio).ok_or(Errno::EOVERFLOW)?;
    let (desde, hasta) = match largo {
        0 => (inicio, None),
        l if l > 0 => (inicio, Some(inicio.checked_add(l - 1).ok_or(Errno::EOVERFLOW)?)),
        l => (inicio.checked_add(l).ok_or(Errno::EINVAL)?, Some(inicio - 1)),
    };
    let desde = u64::try_from(desde).map_err(|_| Errno::EINVAL)?;
    let hasta = match hasta {
        Some(h) => u64::try_from(h).map_err(|_| Errno::EINVAL)?,
        None => u64::MAX,
    };
    Ok(Pedido { tipo, desde, hasta, pid: crudo[3] as u32 as i32 })
}

fn escribir_pedido(dir: u64, tipo: i16, desde: u64, hasta: u64, pid: i32) -> Res<()> {
    let largo = if hasta >= i64::MAX as u64 { 0 } else { hasta - desde + 1 };
    // `l_whence` = desde el principio.
    let crudo: [u64; 4] = [u64::from(tipo as u16), desde, largo, u64::from(pid as u32)];
    crate::usuario::escribir(dir, &crudo)
}

/// Si esperar a `de` haría que `yo` se espere a sí mismo.
fn abrazo(esperas: &BTreeMap<i32, i32>, yo: i32, de: i32) -> bool {
    let mut actual = de;
    for _ in 0..=esperas.len() {
        if actual == yo {
            return true;
        }
        match esperas.get(&actual) {
            Some(&sig) => actual = sig,
            None => return false,
        }
    }
    false
}

/// Las órdenes de candados de `fcntl`.
pub fn fcntl(h: &Hilo, a: &Arc<Abierto>, orden: u32, argumento: u64) -> Res {
    if a.banderas() & crate::archivo::o::RUTA != 0 {
        return Err(Errno::EBADF);
    }
    let del_abierto = matches!(orden, VER_DEL_ABIERTO | PONER_DEL_ABIERTO | PONER_DEL_ABIERTO_ESPERANDO);
    let p = leer_pedido(h, a, argumento)?;
    if del_abierto && p.pid != 0 {
        return Err(Errno::EINVAL);
    }
    let pid = h.proceso.pid;
    let yo = Arc::as_ptr(a) as usize;
    let dueno = if del_abierto { Dueno::Abierto(yo) } else { Dueno::Proceso(pid) };
    let poner = match p.tipo {
        LEER | ESCRIBIR => true,
        SOLTAR => false,
        _ => return Err(Errno::EINVAL),
    };
    let n = Tramo { dueno, desde: p.desde, hasta: p.hasta, exclusivo: p.tipo == ESCRIBIR };
    let id = identidad(h, a)?;
    let c = candados_de(id);
    let r = match orden {
        VER | VER_DEL_ABIERTO => ver(h, &c, a, n, argumento),
        PONER | PONER_ESPERANDO | PONER_DEL_ABIERTO | PONER_DEL_ABIERTO_ESPERANDO => {
            if p.tipo == LEER && !a.puede_leer() || p.tipo == ESCRIBIR && !a.puede_escribir() {
                return Err(Errno::EBADF);
            }
            let espera = matches!(orden, PONER_ESPERANDO | PONER_DEL_ABIERTO_ESPERANDO);
            let r = esperando(h, &c, espera, || intentar_tramo(&c, a, n, poner), |de| match de {
                Dueno::Proceso(de) if !del_abierto => {
                    let mut esperas = ESPERAS.tomar();
                    if abrazo(&esperas, pid, de) {
                        return Err(Errno::EDEADLK);
                    }
                    esperas.insert(pid, de);
                    Ok(())
                }
                _ => Ok(()),
            });
            ESPERAS.tomar().remove(&pid);
            if r.is_ok() && poner {
                if del_abierto {
                    DE_ABIERTO.tomar().insert(yo, id);
                } else {
                    DE_PROCESO.tomar().entry(pid).or_default().insert(id);
                }
            }
            r
        }
        _ => Err(Errno::EINVAL),
    };
    drop(c);
    recoger(id);
    r.map(|()| 0)
}

/// `F_GETLK`: el primer candado que impediría el pedido.
fn ver(h: &Hilo, c: &Candados, a: &Abierto, n: Tramo, dir: u64) -> Res<()> {
    let g = c.estado.tomar();
    let local = g.tramos.iter().find(|x| x.choca(&n)).copied();
    if let Some(x) = local {
        drop(g);
        let tipo = if x.exclusivo { ESCRIBIR } else { LEER };
        let pid = match x.dueno {
            Dueno::Proceso(p) => h.visto(p),
            Dueno::Abierto(_) => -1,
        };
        return escribir_pedido(dir, tipo, x.desde, x.hasta, pid);
    }
    // Si aquí nadie, quizá otra sesión. El servicio mira contra lo de cualquier
    // otro archivo abierto: se pregunta por el espejo, que tiene lo de casa.
    let espejo = match &g.espejo_tramos {
        Some(m) => Some(m.clone()),
        None => espejo_de(a)?,
    };
    let ajeno = match &espejo {
        Some(m) => m
            .cliente
            .probar_candado(m.id, candado::TRAMOS, &[(n.desde, n.hasta, n.exclusivo)])
            .map_err(super::reales::errno)?,
        None => None,
    };
    drop(g);
    match ajeno {
        Some((desde, hasta, exclusivo)) => {
            escribir_pedido(dir, if exclusivo { ESCRIBIR } else { LEER }, desde, hasta, 0)
        }
        None => {
            // Libre: solo cambia el tipo.
            let mut crudo: [u64; 4] = crate::usuario::leer(dir)?;
            crudo[0] = crudo[0] & !0xffff | u64::from(SOLTAR as u16);
            crate::usuario::escribir(dir, &crudo)
        }
    }
}

/// Quita de un archivo los candados que `fuera` diga.
fn soltar(id: Identidad, fuera: impl Fn(Dueno) -> bool) {
    let Some(c) = TABLA.tomar().get(&id).cloned() else { return };
    {
        let mut g = c.estado.tomar();
        let antes = (g.tramos.len(), g.enteros.len());
        g.tramos.retain(|t| !fuera(t.dueno));
        g.enteros.retain(|e| !fuera(Dueno::Abierto(e.0)));
        // Soltar nunca choca: si el servicio falla, lo dirá al cerrar el espejo.
        if g.tramos.len() != antes.0 {
            let _ = reflejar(&g.espejo_tramos, candado::TRAMOS, &union(&g.tramos));
            if g.tramos.is_empty() {
                g.espejo_tramos = None;
            }
        }
        if g.enteros.len() != antes.1 {
            let _ = reflejar(&g.espejo_entero, candado::ENTERO, &union_entera(&g.enteros));
            if g.enteros.is_empty() {
                g.espejo_entero = None;
            }
        }
    }
    c.cola.despertar(ev::TODOS);
    drop(c);
    recoger(id);
}

/// Se cerró un descriptor que nombraba `abierto`: el proceso pierde sus
/// candados de `fcntl` sobre ese archivo.
pub fn al_cerrar(h: &Hilo, abierto: &Arc<Abierto>) {
    let pid = h.proceso.pid;
    if !DE_PROCESO.tomar().contains_key(&pid) {
        return;
    }
    let Ok(id) = identidad(h, abierto) else { return };
    let tenia = {
        let mut de = DE_PROCESO.tomar();
        let tenia = de.get_mut(&pid).is_some_and(|s| s.remove(&id));
        if de.get(&pid).is_some_and(BTreeSet::is_empty) {
            de.remove(&pid);
        }
        tenia
    };
    if tenia {
        soltar(id, |d| d == Dueno::Proceso(pid));
    }
}

/// Se soltó la última referencia a un abierto (lo llama `Abierto::drop`).
pub fn al_soltar_abierto(abierto: usize) {
    let id = DE_ABIERTO.tomar().remove(&abierto);
    if let Some(id) = id {
        soltar(id, |d| d == Dueno::Abierto(abierto));
    }
}

/// El proceso termina: sus candados de `fcntl` se van.
pub fn al_morir(p: &Proceso) {
    let pid = p.pid;
    ESPERAS.tomar().remove(&pid);
    let ids = DE_PROCESO.tomar().remove(&pid);
    for id in ids.into_iter().flatten() {
        soltar(id, |d| d == Dueno::Proceso(pid));
    }
}
