//! Espacios de nombres: usuario, red, comunicación (System V y colas POSIX),
//! procesos, nombre de la máquina, cgroups y tiempo; el de montajes lo lleva cada
//! `ContextoRutas`. Quien no pidió ninguno está en los de su distribución.
//!
//! Cada espacio es del espacio de usuario en que se creó. Las capacidades valen
//! sobre lo que es del de uno y de los que cuelgan de él: `Credenciales::puede` es
//! siempre sobre la distribución, y lo que tiene otro dueño pregunta `puede_sobre`.
//!
//! Dentro de la personalidad un proceso, un hilo, un grupo y una sesión tienen un
//! solo número, el de la distribución. El que tienen en un espacio de procesos
//! solo aparece al recibirlo de un programa (`Proceso::global`) y al dárselo
//! (`Proceso::visto`). Con usuarios y grupos es igual: `uid_global` y `uid_visto`.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use biblioteca::sinc::Mutex;

use super::nacer::clon;
use crate::archivos::rutas::ContextoRutas;
use crate::errno::{Errno, Res};
use crate::eventos::EspacioIpc;
use crate::hilo::Hilo;
use crate::proceso::{PID_MAXIMO, Proceso, TABLA};
use crate::senales::{self, Info, num};
use crate::sistema::Credenciales;
use crate::sistema::identidad::{self, cap};

/// Espacios de usuario uno dentro de otro, como mucho.
const NIVELES: u32 = 32;
/// Con quién se ve lo que no está en el mapa.
pub const SIN_MAPA: u32 = 65534;

/// Renglones de un mapa, como mucho.
const RENGLONES: usize = 340;

/// Números de `/proc/<pid>/ns`: los de la distribución quedan debajo.
static SIGUIENTE: AtomicU64 = AtomicU64::new(4_026_532_000);

fn numero_nuevo() -> u64 {
    SIGUIENTE.fetch_add(1, Ordering::Relaxed)
}

/// El espacio de usuario dueño de algo; `None` = el de la distribución.
pub type Dueno = Option<Arc<EspacioUsuario>>;

/// De qué es un identificador.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Id {
    Uid,
    Gid,
}

/// Los `cuantos` identificadores desde `adentro` son los globales desde `global`.
#[derive(Clone, Copy)]
struct Renglon {
    adentro: u32,
    global: u32,
    cuantos: u32,
}

#[derive(Default)]
struct Mapas {
    uid: Vec<Renglon>,
    gid: Vec<Renglon>,
    sin_grupos: bool,
}

impl Mapas {
    fn de(&self, cual: Id) -> &[Renglon] {
        if cual == Id::Uid { &self.uid } else { &self.gid }
    }
}

/// Un espacio de usuario, con el mapa de cómo se ven en él los usuarios y grupos
/// de la distribución.
pub struct EspacioUsuario {
    pub numero: u64,
    pub padre: Dueno,
    nivel: u32,
    /// Quién lo creó: desde el espacio que lo contiene manda en él.
    pub creador: u32,
    mapas: Mutex<Mapas>,
}

impl EspacioUsuario {
    /// Cómo se ve aquí el identificador `global`; `None` si no está en el mapa.
    pub fn visto(&self, cual: Id, global: u32) -> Option<u32> {
        let m = self.mapas.tomar();
        let r = m.de(cual).iter().find(|r| global >= r.global && global - r.global < r.cuantos)?;
        Some(r.adentro + (global - r.global))
    }

    /// De quién es el identificador que aquí es `visto`.
    pub fn global(&self, cual: Id, visto: u32) -> Option<u32> {
        let m = self.mapas.tomar();
        let r = m.de(cual).iter().find(|r| visto >= r.adentro && visto - r.adentro < r.cuantos)?;
        Some(r.global + (visto - r.adentro))
    }

    /// `setgroups` se puede usar.
    pub fn con_grupos(&self) -> bool {
        let m = self.mapas.tomar();
        !m.sin_grupos && !m.gid.is_empty()
    }
}

/// Cómo se ve en `e` un identificador global.
pub fn id_visto(e: Option<&Arc<EspacioUsuario>>, cual: Id, global: u32) -> u32 {
    e.map_or(global, |e| e.visto(cual, global).unwrap_or(SIN_MAPA))
}

/// El identificador global de lo que en `e` es `visto`.
pub fn id_global(e: Option<&Arc<EspacioUsuario>>, cual: Id, visto: u32) -> Option<u32> {
    match e {
        Some(e) => e.global(cual, visto),
        None => Some(visto).filter(|v| *v != u32::MAX),
    }
}

/// Un usuario como lo ve `h`.
pub fn uid_visto(h: &Hilo, global: u32) -> u32 {
    id_visto(h.credenciales().espacio.as_ref(), Id::Uid, global)
}

/// Un grupo como lo ve `h`.
pub fn gid_visto(h: &Hilo, global: u32) -> u32 {
    id_visto(h.credenciales().espacio.as_ref(), Id::Gid, global)
}

/// El usuario que un programa llama `visto`; `EINVAL` si en su espacio no es nadie.
pub fn uid_global(h: &Hilo, visto: u32) -> Res<u32> {
    id_global(h.credenciales().espacio.as_ref(), Id::Uid, visto).ok_or(Errno::EINVAL)
}

pub fn gid_global(h: &Hilo, visto: u32) -> Res<u32> {
    id_global(h.credenciales().espacio.as_ref(), Id::Gid, visto).ok_or(Errno::EINVAL)
}

/// El mismo espacio de usuario.
pub fn mismo_usuario(a: &Dueno, b: &Dueno) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// `c` tiene la capacidad `n` sobre lo que es de `dueno`: está en ese espacio y
/// la tiene, o en uno que lo contiene y la tiene o lo creó.
pub fn puede_sobre(c: &Credenciales, dueno: Option<&Arc<EspacioUsuario>>, n: u32) -> bool {
    let mut e = dueno.cloned();
    loop {
        if mismo_usuario(&e, &c.espacio) {
            return c.puede_en_su_espacio(n);
        }
        let Some(x) = e else { return false };
        if x.creador == c.euid && mismo_usuario(&x.padre, &c.espacio) {
            return true;
        }
        e = x.padre.clone();
    }
}

/// Un espacio de red aparte: solo con `lo` y con sus propios nombres abstractos.
pub struct EspacioRed {
    pub numero: u64,
    pub dueno: Dueno,
    /// Su `lo` y los sockets de Internet que hay en él.
    pub(crate) lazo: Mutex<crate::red::Lazo>,
}

/// Un nombre de máquina aparte (`CLONE_NEWUTS`).
pub struct EspacioNombres {
    pub numero: u64,
    pub dueno: Dueno,
    pub equipo: Mutex<String>,
    pub dominio: Mutex<Vec<u8>>,
}

/// Solo existe el grupo raíz: desde cualquiera se ve `/`.
pub struct EspacioGrupos {
    pub numero: u64,
    pub dueno: Dueno,
}

/// Cuánto se corren el reloj monotónico y el de desde el arranque, en
/// nanosegundos.
pub struct EspacioTiempo {
    pub numero: u64,
    pub dueno: Dueno,
    monotonico: AtomicI64,
    arranque: AtomicI64,
    /// Ya entró alguien: no se mueven más.
    fijo: AtomicBool,
}

/// Hay o hubo algún espacio de tiempo: si no, leer la hora no lo busca.
static HAY_TIEMPO: AtomicBool = AtomicBool::new(false);

/// En cuáles está un hilo; `None` = en el de su distribución.
#[derive(Clone, Default)]
pub struct Espacios {
    pub red: Option<Arc<EspacioRed>>,
    pub ipc: Option<Arc<EspacioIpc>>,
    /// Donde nacen sus hijos, si no es el de su proceso (`CLONE_NEWPID`).
    pub hijos: Option<Arc<EspacioPid>>,
    pub nombres: Option<Arc<EspacioNombres>>,
    pub grupos: Option<Arc<EspacioGrupos>>,
    pub tiempo: Option<Arc<EspacioTiempo>>,
    /// En el que entran sus hijos, y él al ejecutar otro programa.
    pub tiempo_hijos: Option<Arc<EspacioTiempo>>,
}

#[derive(Default)]
struct Numeros {
    ultimo: i32,
    /// El que tiene el 1, con su número de la distribución.
    primero: i32,
    /// El primero murió: ya no nace nadie.
    cerrado: bool,
    /// Del número de aquí al de la distribución, y al revés.
    afuera: BTreeMap<i32, i32>,
    adentro: BTreeMap<i32, i32>,
}

/// Un espacio de procesos: su propia cuenta desde el 1. Quien está en él tiene
/// número también en los que lo contienen; de los de fuera no ve ninguno.
pub struct EspacioPid {
    pub numero: u64,
    pub dueno: Dueno,
    nivel: u32,
    pub padre: Option<Arc<EspacioPid>>,
    numeros: Mutex<Numeros>,
}

/// Por número: `/proc` guarda el del espacio que muestra.
static DE_PROCESOS: Mutex<BTreeMap<u64, Weak<EspacioPid>>> = Mutex::new(BTreeMap::new());

/// El espacio de procesos de ese número, si queda alguien en él.
pub fn de_procesos(numero: u64) -> Option<Arc<EspacioPid>> {
    DE_PROCESOS.tomar().get(&numero).and_then(Weak::upgrade)
}

impl EspacioPid {
    fn nuevo(padre: Option<Arc<EspacioPid>>, dueno: Dueno) -> Res<Arc<EspacioPid>> {
        let nivel = padre.as_ref().map_or(0, |e| e.nivel) + 1;
        if nivel > NIVELES {
            return Err(Errno::ENOSPC);
        }
        let e = Arc::new(EspacioPid { numero: numero_nuevo(), dueno, nivel, padre, numeros: Mutex::new(Numeros::default()) });
        let mut todos = DE_PROCESOS.tomar();
        todos.retain(|_, e| e.strong_count() != 0);
        todos.insert(e.numero, Arc::downgrade(&e));
        Ok(e)
    }

    /// Este y los que lo contienen.
    pub fn hacia_arriba(&self) -> impl Iterator<Item = &EspacioPid> {
        core::iter::successors(Some(self), |e| e.padre.as_deref())
    }

    /// El número que tiene aquí `global`; 0 si no se ve.
    pub fn visto(&self, global: i32) -> i32 {
        self.numeros.tomar().adentro.get(&global).copied().unwrap_or(0)
    }

    /// De quién es aquí el número `visto`.
    pub fn global(&self, visto: i32) -> Option<i32> {
        self.numeros.tomar().afuera.get(&visto).copied()
    }

    /// El proceso 1, con su número de la distribución.
    pub fn primero(&self) -> i32 {
        self.numeros.tomar().primero
    }

    pub fn cerrado(&self) -> bool {
        self.numeros.tomar().cerrado
    }

    /// Le da número a `global` aquí y en los que contienen a este.
    fn apuntar(&self, global: i32) -> Res<()> {
        for e in self.hacia_arriba() {
            let mut n = e.numeros.tomar();
            if n.cerrado {
                return Err(Errno::ENOMEM);
            }
            loop {
                n.ultimo = if n.ultimo >= PID_MAXIMO - 1 { 300 } else { n.ultimo + 1 };
                if !n.afuera.contains_key(&n.ultimo) {
                    break;
                }
            }
            let suyo = n.ultimo;
            if suyo == 1 {
                n.primero = global;
            }
            n.afuera.insert(suyo, global);
            n.adentro.insert(global, suyo);
        }
        Ok(())
    }

    /// `global` ya no nombra a nadie.
    pub fn olvidar(&self, global: i32) {
        for e in self.hacia_arriba() {
            let mut n = e.numeros.tomar();
            if let Some(suyo) = n.adentro.remove(&global) {
                n.afuera.remove(&suyo);
            }
        }
    }
}

/// El número de quien está por nacer: si no nace, se devuelve.
pub struct Apunte {
    espacio: Option<Arc<EspacioPid>>,
    global: i32,
}

impl Apunte {
    pub fn nuevo(espacio: Option<Arc<EspacioPid>>, global: i32) -> Res<Apunte> {
        let a = Apunte { espacio, global };
        if let Some(e) = &a.espacio {
            e.apuntar(global)?;
        }
        Ok(a)
    }

    pub fn nacido(mut self) {
        self.espacio = None;
    }
}

impl Drop for Apunte {
    fn drop(&mut self) {
        let Some(e) = &self.espacio else { return };
        e.olvidar(self.global);
        let mut n = e.numeros.tomar();
        if n.primero == self.global {
            // El siguiente que nazca será el primero.
            (n.primero, n.ultimo) = (0, 0);
        }
    }
}

/// Dónde nacen los hijos de `h`.
pub fn de_los_hijos(h: &Hilo, e: &Espacios) -> Option<Arc<EspacioPid>> {
    e.hijos.clone().or_else(|| h.proceso.espacio.clone())
}

/// Si a `p` no le hace nada la señal `s`, sin manejador, por ser el primero de
/// su espacio: ni `SIGKILL` desde dentro. `emisor`: quién la manda (0 = nadie).
pub fn protege(p: &Proceso, s: i32, emisor: i32) -> bool {
    let Some(e) = p.espacio.as_ref().filter(|e| e.primero() == p.pid) else { return false };
    if matches!(s, num::KILL | num::STOP) {
        return emisor != 0 && e.visto(emisor) != 0;
    }
    senales::accion(p, s).manejador == 0
}

/// Murió `p`: si era el primero de su espacio, mueren todos los que quedan.
pub fn al_morir(p: &Proceso) {
    let Some(e) = p.espacio.as_ref().filter(|e| e.primero() == p.pid) else { return };
    e.numeros.tomar().cerrado = true;
    for x in TABLA.todos().iter().filter(|x| x.pid != p.pid && e.visto(x.pid) != 0) {
        // `SIGKILL` siempre es un número válido.
        let _ = senales::a_proceso(x, Info::del_sistema(num::KILL));
    }
}

/// El espacio de red de `h`, si no es el de su distribución.
pub fn red(h: &Hilo) -> Option<Arc<EspacioRed>> {
    h.datos.espacios.tomar().red.clone()
}

/// `otro` es el espacio de usuario `mio` o cuelga de él.
pub fn contiene(mio: &Dueno, otro: &Dueno) -> bool {
    let Some(mio) = mio else { return true };
    core::iter::successors(otro.as_ref(), |o| o.padre.as_ref()).any(|o| Arc::ptr_eq(o, mio))
}

/// Si quien tiene `a` puede mirar dentro de quien tiene `b`: están en el mismo
/// espacio de usuario o el de `b` cuelga del de `a`.
pub fn alcanza(a: &Credenciales, b: &Credenciales) -> bool {
    contiene(&a.espacio, &b.espacio)
}

fn usuario_nuevo(h: &Hilo, c: &Credenciales) -> Res<Arc<Credenciales>> {
    let nivel = c.espacio.as_ref().map_or(0, |e| e.nivel) + 1;
    if nivel > NIVELES {
        return Err(Errno::ENOSPC);
    }
    // Quien no tiene número en el suyo no puede dárselo a otro, y con la raíz
    // cambiada las capacidades nuevas dejarían salir de ella.
    let con_numeros =
        c.espacio.as_ref().is_none_or(|e| e.visto(Id::Uid, c.euid).is_some() && e.visto(Id::Gid, c.egid).is_some());
    if !con_numeros || h.rutas().raiz().ruta != b"/" {
        return Err(Errno::EPERM);
    }
    let sin_grupos = c.espacio.as_ref().is_some_and(|e| e.mapas.tomar().sin_grupos);
    let nuevo = EspacioUsuario {
        numero: numero_nuevo(),
        padre: c.espacio.clone(),
        nivel,
        creador: c.euid,
        mapas: Mutex::new(Mapas { sin_grupos, ..Mapas::default() }),
    };
    identidad::en_espacio(c, Arc::new(nuevo))
}

/// Las credenciales y los espacios que piden `banderas`, sin ponérselos a nadie;
/// el de montajes, si lo piden, lo hace `rutas_aparte`. Los de procesos y de
/// tiempo son para los hijos.
pub fn pedir(h: &Hilo, banderas: u64) -> Res<(Arc<Credenciales>, Espacios)> {
    let mut c = h.credenciales();
    let mut e = h.datos.espacios.tomar().clone();
    let pedidos = banderas & (clon::ESPACIOS | clon::TIEMPO);
    if pedidos == 0 {
        return Ok((c, e));
    }
    if pedidos & clon::USUARIOS != 0 {
        c = usuario_nuevo(h, &c)?;
    }
    if pedidos & !clon::USUARIOS != 0 && !c.puede_en_su_espacio(cap::SYS_ADMIN) {
        return Err(Errno::EPERM);
    }
    let dueno = || c.espacio.clone();
    if pedidos & clon::RED != 0 {
        e.red = Some(Arc::new(EspacioRed { numero: numero_nuevo(), dueno: dueno(), lazo: Mutex::new(crate::red::Lazo::nuevo()) }));
    }
    if pedidos & clon::COMUNICACION != 0 {
        e.ipc = Some(EspacioIpc::aislado(numero_nuevo(), dueno()));
    }
    if pedidos & clon::PROCESOS != 0 {
        if e.hijos.is_some() {
            return Err(Errno::EINVAL);
        }
        e.hijos = Some(EspacioPid::nuevo(h.proceso.espacio.clone(), dueno())?);
    }
    if pedidos & clon::EQUIPO != 0 {
        let (equipo, dominio) = nombres(h);
        let nuevo = EspacioNombres { numero: numero_nuevo(), dueno: dueno(), equipo: Mutex::new(equipo), dominio: Mutex::new(dominio) };
        e.nombres = Some(Arc::new(nuevo));
    }
    if pedidos & clon::GRUPOS != 0 {
        e.grupos = Some(Arc::new(EspacioGrupos { numero: numero_nuevo(), dueno: dueno() }));
    }
    if pedidos & clon::TIEMPO != 0 {
        let de = |f: fn(&EspacioTiempo) -> &AtomicI64| e.tiempo_hijos.as_ref().map_or(0, |t| f(t).load(Ordering::SeqCst));
        let (monotonico, arranque) = (de(|t| &t.monotonico), de(|t| &t.arranque));
        HAY_TIEMPO.store(true, Ordering::SeqCst);
        e.tiempo_hijos = Some(Arc::new(EspacioTiempo {
            numero: numero_nuevo(),
            dueno: dueno(),
            monotonico: AtomicI64::new(monotonico),
            arranque: AtomicI64::new(arranque),
            fijo: AtomicBool::new(false),
        }));
    }
    Ok((c, e))
}

/// Las rutas de `h` en un espacio de montajes nuevo, que será de quien tenga `c`.
pub fn rutas_aparte(h: &Hilo, c: &Credenciales) -> Arc<ContextoRutas> {
    h.rutas().aparte(numero_nuevo(), c.espacio.clone())
}

// ---- El nombre de la máquina --------------------------------------------------

/// El nombre de la máquina y el dominio NIS que ve `h`.
pub fn nombres(h: &Hilo) -> (String, Vec<u8>) {
    let suyo = h.datos.espacios.tomar().nombres.clone();
    if let Some(n) = suyo {
        return (n.equipo.tomar().clone(), n.dominio.tomar().clone());
    }
    let mundo = &h.proceso.mundo;
    let mut equipo = mundo.equipo.tomar().clone();
    if equipo.is_empty() {
        equipo = crate::sistema::nombre_equipo();
    }
    (equipo, mundo.dominio.tomar().clone())
}

/// `sethostname` y `setdomainname`.
pub fn nombrar(h: &Hilo, texto: &[u8], dominio: bool) -> Res<()> {
    let suyo = h.datos.espacios.tomar().nombres.clone();
    if !puede_sobre(&h.credenciales(), suyo.as_ref().and_then(|n| n.dueno.as_ref()), cap::SYS_ADMIN) {
        return Err(Errno::EPERM);
    }
    let mundo = &h.proceso.mundo;
    let (de_equipo, de_dominio) = suyo.as_ref().map_or((&mundo.equipo, &mundo.dominio), |n| (&n.equipo, &n.dominio));
    if dominio {
        *de_dominio.tomar() = texto.to_vec();
    } else {
        *de_equipo.tomar() = String::from_utf8_lossy(texto).into_owned();
    }
    Ok(())
}

// ---- El tiempo ----------------------------------------------------------------

/// Cuánto se le suma al reloj monotónico (o al de desde el arranque) para lo que
/// ve `h`.
pub fn desfase(h: &Hilo, desde_arranque: bool) -> i64 {
    if !HAY_TIEMPO.load(Ordering::Relaxed) {
        return 0;
    }
    let suyo = h.datos.espacios.tomar().tiempo.clone();
    suyo.map_or(0, |t| if desde_arranque { &t.arranque } else { &t.monotonico }.load(Ordering::SeqCst))
}

impl Espacios {
    /// Entra en el espacio de tiempo que tenía para sus hijos. Si cambia, el vDSO
    /// de su memoria tiene que preguntar la hora (`vdso::preguntar`).
    pub fn entrar_en_tiempo(&mut self) -> bool {
        let igual = match (&self.tiempo, &self.tiempo_hijos) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if let Some(t) = &self.tiempo_hijos {
            t.fijo.store(true, Ordering::SeqCst);
        }
        self.tiempo = self.tiempo_hijos.clone();
        !igual
    }
}

/// `/proc/<pid>/timens_offsets`.
pub fn leer_desfases(q: &Hilo) -> String {
    let t = q.datos.espacios.tomar().tiempo_hijos.clone();
    let renglon = |nombre: &str, ns: i64| format!("{nombre:<10} {:>10} {:>9}\n", ns.div_euclid(SEGUNDO), ns.rem_euclid(SEGUNDO));
    let de = |f: fn(&EspacioTiempo) -> &AtomicI64| t.as_ref().map_or(0, |t| f(t).load(Ordering::SeqCst));
    renglon("monotonic", de(|t| &t.monotonico)) + &renglon("boottime", de(|t| &t.arranque))
}

const SEGUNDO: i64 = 1_000_000_000;

pub fn escribir_desfases(h: &Hilo, q: &Hilo, datos: &[u8]) -> Res<()> {
    let t = q.datos.espacios.tomar().tiempo_hijos.clone();
    let texto = core::str::from_utf8(datos).map_err(|_| Errno::EINVAL)?;
    let mut nuevos = Vec::new();
    for renglon in texto.lines().filter(|l| !l.trim().is_empty()) {
        let partes: Vec<&str> = renglon.split_ascii_whitespace().collect();
        let [reloj, segundos, ns] = partes[..] else { return Err(Errno::EINVAL) };
        let arranque = match reloj {
            "monotonic" | "1" => false,
            "boottime" | "7" => true,
            _ => return Err(Errno::EINVAL),
        };
        let segundos: i64 = segundos.parse().map_err(|_| Errno::EINVAL)?;
        let ns: i64 = ns.parse().ok().filter(|n| (0..SEGUNDO).contains(n)).ok_or(Errno::EINVAL)?;
        let total = segundos.checked_mul(SEGUNDO).and_then(|s| s.checked_add(ns)).ok_or(Errno::ERANGE)?;
        // Ningún reloj puede quedar antes de cero ni cerca de desbordarse.
        let queda = biblioteca::tiempo::monotonico().checked_add(total).ok_or(Errno::ERANGE)?;
        if !(0..=i64::MAX / 2).contains(&queda) {
            return Err(Errno::ERANGE);
        }
        nuevos.push((arranque, total));
    }
    // El de la distribución no se corre.
    let Some(t) = t else { return Err(Errno::EACCES) };
    if !puede_sobre(&h.credenciales(), t.dueno.as_ref(), cap::SYS_TIME) {
        return Err(Errno::EPERM);
    }
    if t.fijo.load(Ordering::SeqCst) {
        return Err(Errno::EACCES);
    }
    for (arranque, total) in nuevos {
        if arranque { &t.arranque } else { &t.monotonico }.store(total, Ordering::SeqCst);
    }
    Ok(())
}

// ---- Lo que muestra `/proc` ---------------------------------------------------

/// `global` en cada espacio de `p`, de fuera adentro, desde `vista` (`None` = la
/// distribución).
pub fn numeros(p: &Proceso, global: i32, vista: Option<&EspacioPid>) -> String {
    let mut v: Vec<i32> = Vec::new();
    for e in p.espacio.iter().flat_map(|e| e.hacia_arriba()) {
        v.push(e.visto(global));
        if vista.is_some_and(|x| x.numero == e.numero) {
            break;
        }
    }
    if vista.is_none() {
        v.push(global);
    }
    v.iter().rev().map(|n| format!("{n}")).collect::<Vec<_>>().join("\t")
}

// ---- `uid_map`, `gid_map` y `setgroups` --------------------------------------

/// Cuál de los tres archivos.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mapa {
    Uid,
    Gid,
    Grupos,
}

/// Los renglones se cuentan desde el espacio de `h`, o desde el de encima si es el
/// mismo.
pub fn leer_mapa(h: &Hilo, q: &Hilo, cual: Mapa) -> String {
    let renglon = |a: u32, b: u32, cuantos: u32| format!("{a:>10} {b:>10} {cuantos:>10}\n");
    let c = q.credenciales();
    let Some(e) = &c.espacio else {
        return if cual == Mapa::Grupos { String::from("allow\n") } else { renglon(0, 0, u32::MAX) };
    };
    let id = match cual {
        Mapa::Grupos => return String::from(if e.mapas.tomar().sin_grupos { "deny\n" } else { "allow\n" }),
        Mapa::Uid => Id::Uid,
        Mapa::Gid => Id::Gid,
    };
    let mio = h.credenciales().espacio.clone();
    let desde = if mismo_usuario(&mio, &c.espacio) { &e.padre } else { &mio };
    let renglones = e.mapas.tomar().de(id).to_vec();
    renglones
        .iter()
        .map(|r| {
            let afuera = desde.as_ref().map_or(Some(r.global), |d| d.visto(id, r.global)).unwrap_or(u32::MAX);
            renglon(r.adentro, afuera, r.cuantos)
        })
        .collect()
}

/// Lo que `h` escribe en el mapa de `q`.
pub fn escribir_mapa(h: &Hilo, q: &Hilo, cual: Mapa, datos: &[u8]) -> Res<()> {
    let (yo, suyas) = (h.credenciales(), q.credenciales());
    let e = suyas.espacio.as_ref().ok_or(Errno::EPERM)?;
    // Desde dentro o desde el espacio que lo contiene.
    if !mismo_usuario(&yo.espacio, &suyas.espacio) && !mismo_usuario(&yo.espacio, &e.padre)
        || !puede_sobre(&yo, Some(e), cap::SYS_ADMIN)
    {
        return Err(Errno::EPERM);
    }
    let texto = core::str::from_utf8(datos).map_err(|_| Errno::EINVAL)?;
    let (id, capacidad, propio) = match cual {
        Mapa::Grupos => {
            let mut m = e.mapas.tomar();
            return match texto.trim() {
                "deny" if m.gid.is_empty() || m.sin_grupos => {
                    m.sin_grupos = true;
                    Ok(())
                }
                "allow" if !m.sin_grupos => Ok(()),
                "deny" | "allow" => Err(Errno::EPERM),
                _ => Err(Errno::EINVAL),
            };
        }
        Mapa::Uid => (Id::Uid, cap::SETUID, yo.euid),
        Mapa::Gid => (Id::Gid, cap::SETGID, yo.egid),
    };
    let mut pedidos: Vec<[u32; 3]> = Vec::new();
    for renglon in texto.lines().filter(|l| !l.trim().is_empty()) {
        let numeros: Vec<u32> =
            renglon.split_ascii_whitespace().map(|p| p.parse().map_err(|_| Errno::EINVAL)).collect::<Res<_>>()?;
        let nuevo: [u32; 3] = numeros.try_into().map_err(|_| Errno::EINVAL)?;
        let [adentro, afuera, cuantos] = nuevo;
        let choca = |a: u32, b: u32, n: u32| a < b.saturating_add(n) && b < a.saturating_add(cuantos);
        if cuantos == 0
            || adentro.checked_add(cuantos).is_none()
            || afuera.checked_add(cuantos).is_none()
            || pedidos.iter().any(|p| choca(adentro, p[0], p[2]) || choca(afuera, p[1], p[2]))
            || pedidos.len() >= RENGLONES
        {
            return Err(Errno::EINVAL);
        }
        pedidos.push(nuevo);
    }
    // Lo de fuera son números del espacio que lo contiene.
    let mut mapa = Vec::new();
    for [adentro, afuera, cuantos] in &pedidos {
        let global = match &e.padre {
            None => *afuera,
            Some(p) => {
                let m = p.mapas.tomar();
                let cabe = |r: &&Renglon| *afuera >= r.adentro && afuera + cuantos <= r.adentro + r.cuantos;
                m.de(id).iter().find(cabe).map(|r| r.global + (afuera - r.adentro)).ok_or(Errno::EPERM)?
            }
        };
        mapa.push(Renglon { adentro: *adentro, global, cuantos: *cuantos });
    }
    let solo_yo = matches!(mapa[..], [Renglon { global, cuantos: 1, .. }] if global == propio) && yo.euid == e.creador;
    let mut m = e.mapas.tomar();
    if mapa.is_empty() {
        return Err(Errno::EINVAL);
    }
    // Se escribe una vez. Uno mismo se puede poner con el número que quiera (el
    // grupo, tras renunciar a `setgroups`); a los demás, quien manda en ellos.
    if !m.de(id).is_empty() || !(solo_yo && (id == Id::Uid || m.sin_grupos)) && !puede_sobre(&yo, e.padre.as_ref(), capacidad) {
        return Err(Errno::EPERM);
    }
    *(if id == Id::Uid { &mut m.uid } else { &mut m.gid }) = mapa;
    Ok(())
}
