//! Señales de Linux: qué manda cada una, a quién, y cómo la recibe el programa.
//!
//! Aquí se mandan, se guardan y se sacan; `entrega` las pone en el programa.
//! Candados: nunca dos de este módulo a la vez, salvo `situacion` y después
//! las `senales_internas` de un hilo (al contar los que ya pararon).

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use biblioteca::sinc::Mutex;

use crate::errno::{Errno, Res};
use crate::espera::{Cola, ev};
use crate::hilo::Hilo;
use crate::proceso::{Proceso, Situacion, TABLA};
use crate::procesos::{espacios, ptrace};
use crate::sistema::limite;
use crate::usuario;

pub mod entrega;
pub mod llamadas;
pub mod relojes;

pub use entrega::{antes_de_volver, excepcion, tamano_marco};
pub use llamadas::atender;

/// Números de señal de x86_64.
pub mod num {
    macro_rules! numeros { ($($n:ident = $v:expr;)*) => { $(pub const $n: i32 = $v;)* } }
    numeros! {
        HUP = 1; INT = 2; QUIT = 3; ILL = 4; TRAP = 5; ABRT = 6; BUS = 7; FPE = 8; KILL = 9; USR1 = 10; SEGV = 11; USR2 = 12;
        PIPE = 13; ALRM = 14; TERM = 15; STKFLT = 16; CHLD = 17; CONT = 18; STOP = 19; TSTP = 20; TTIN = 21; TTOU = 22; URG = 23;
        XCPU = 24; XFSZ = 25; VTALRM = 26; PROF = 27; WINCH = 28; IO = 29; PWR = 30; SYS = 31; RTMIN = 32; MAXIMA = 64;
    }
}

/// Conjunto de señales: la señal `n` es el bit `n - 1`, como `sigset_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Conjunto(pub u64);

impl Conjunto {
    pub const fn de(senal: i32) -> Conjunto {
        Conjunto(1 << (senal - 1))
    }

    pub const fn tiene(self, senal: i32) -> bool {
        self.0 & Conjunto::de(senal).0 != 0
    }

    /// Sin `KILL` ni `STOP`, que no se pueden tapar.
    pub const fn tapable(self) -> Conjunto {
        Conjunto(self.0 & !(Conjunto::de(num::KILL).0 | Conjunto::de(num::STOP).0))
    }

    pub const fn con(self, otro: Conjunto) -> Conjunto {
        Conjunto(self.0 | otro.0)
    }

    pub const fn resto(self) -> Conjunto {
        Conjunto(!self.0)
    }
}

/// Las que paran.
const PARADAS: Conjunto =
    Conjunto::de(num::STOP).con(Conjunto::de(num::TSTP)).con(Conjunto::de(num::TTIN)).con(Conjunto::de(num::TTOU));

/// Las que produce una instrucción: salen antes que las demás.
const SINCRONAS: Conjunto = Conjunto::de(num::SEGV)
    .con(Conjunto::de(num::BUS))
    .con(Conjunto::de(num::ILL))
    .con(Conjunto::de(num::TRAP))
    .con(Conjunto::de(num::FPE))
    .con(Conjunto::de(num::SYS));

/// `si_code`.
pub mod codigo {
    pub const USUARIO: i32 = 0;
    pub const NUCLEO: i32 = 0x80;
    pub const COLA: i32 = -1;
    pub const RELOJ: i32 = -2;
    pub const MENSAJE: i32 = -3;
    pub const HILO: i32 = -6;
}

/// `si_code` de `SIGCHLD`.
pub mod hijo {
    pub const SALIO: i32 = 1;
    pub const MATADO: i32 = 2;
    pub const VOLCADO: i32 = 3;
    pub const ATRAPADO: i32 = 4;
    pub const PARADO: i32 = 5;
    pub const CONTINUO: i32 = 6;
}

/// Banderas de `sigaction`.
pub mod sa {
    pub const NOCLDSTOP: u64 = 1;
    pub const NOCLDWAIT: u64 = 2;
    pub const SIGINFO: u64 = 4;
    pub const EXPOSE_TAGBITS: u64 = 0x800;
    pub const RESTORER: u64 = 0x0400_0000;
    pub const ONSTACK: u64 = 0x0800_0000;
    pub const RESTART: u64 = 0x1000_0000;
    pub const NODEFER: u64 = 0x4000_0000;
    pub const RESETHAND: u64 = 0x8000_0000;
    pub const CONOCIDAS: u64 = NOCLDSTOP | NOCLDWAIT | SIGINFO | EXPOSE_TAGBITS | RESTORER | ONSTACK | RESTART | NODEFER | RESETHAND;
}

/// Una señal con lo que lleva (`siginfo_t`, lo que no depende de cada una en `datos`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Info {
    pub senal: i32,
    pub errno: i32,
    pub codigo: i32,
    /// Bytes 16..128 de `siginfo_t`, de 8 en 8.
    pub datos: [u64; 14],
    /// Quién la manda, con su número de la distribución (0 = ninguno que
    /// traducir): en `datos` va como lo ve quien la recibe.
    pub emisor: i32,
}

impl Info {
    /// De un proceso a otro (`kill`, `tgkill`).
    pub fn de_proceso(senal: i32, codigo: i32, pid: i32, uid: u32) -> Info {
        let mut i = Info { senal, codigo, emisor: pid, ..Info::default() };
        i.datos[0] = pid as u32 as u64 | (uid as u64) << 32;
        i
    }

    /// De la propia personalidad (`SI_KERNEL`).
    pub fn del_sistema(senal: i32) -> Info {
        Info { senal, codigo: codigo::NUCLEO, ..Info::default() }
    }

    /// De un hijo que cambió (`SIGCHLD`); `codigo` es `CLD_*`.
    pub fn de_hijo(senal: i32, codigo: i32, pid: i32, uid: u32, estado: i32) -> Info {
        let mut i = Info::de_proceso(senal, codigo, pid, uid);
        i.datos[1] = estado as u32 as u64;
        i
    }

    /// De una instrucción que falló (`si_addr`).
    pub fn de_fallo(senal: i32, codigo: i32, direccion: u64) -> Info {
        let mut i = Info { senal, codigo, ..Info::default() };
        i.datos[0] = direccion;
        i
    }

    /// Los 128 bytes de `siginfo_t`.
    pub fn a_siginfo(&self) -> [u64; 16] {
        let mut v = [0; 16];
        v[0] = self.senal as u32 as u64 | (self.errno as u32 as u64) << 32;
        v[1] = self.codigo as u32 as u64;
        v[2..].copy_from_slice(&self.datos);
        v
    }

    pub fn de_siginfo(v: &[u64; 16]) -> Info {
        let mut i = Info { senal: v[0] as i32, errno: (v[0] >> 32) as i32, codigo: v[1] as i32, datos: [0; 14], emisor: 0 };
        i.datos.copy_from_slice(&v[2..]);
        i
    }
}

/// Señales que esperan: las normales una vez cada una, las de tiempo real en orden.
#[derive(Debug, Default)]
pub struct Pendientes {
    pub cola: VecDeque<Info>,
}

impl Pendientes {
    pub fn conjunto(&self) -> Conjunto {
        Conjunto(self.cola.iter().fold(0, |c, i| c | Conjunto::de(i.senal).0))
    }

    /// Saca la de número menor que esté en `cuales`.
    pub fn sacar(&mut self, cuales: Conjunto) -> Option<Info> {
        let i = self.cola.iter().enumerate().filter(|(_, i)| cuales.tiene(i.senal)).min_by_key(|(n, i)| (i.senal, *n))?.0;
        self.cola.remove(i)
    }
}

/// `struct sigaction`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Accion {
    /// 0 = lo predeterminado, 1 = ignorarla, otra = manejador.
    pub manejador: u64,
    pub banderas: u64,
    pub restaurador: u64,
    pub mascara: Conjunto,
}

#[derive(Clone, Debug)]
pub struct Acciones(pub [Accion; 65]);

impl Default for Acciones {
    fn default() -> Acciones {
        Acciones([Accion::default(); 65])
    }
}

/// Pila alterna (`sigaltstack`).
#[derive(Clone, Copy, Debug, Default)]
pub struct PilaAlterna {
    pub base: u64,
    pub banderas: u32,
    pub largo: u64,
}

/// Lo que es de cada hilo.
#[derive(Debug, Default)]
pub struct SenalesHilo {
    pub mascara: Conjunto,
    pub pendientes: Pendientes,
    pub pila: PilaAlterna,
}

/// Lo que de cada hilo solo usa este módulo.
#[derive(Debug, Default)]
pub struct Internas {
    /// Del último fallo (`cr2`, `err` y `trapno` del marco).
    pub cr2: u64,
    pub error: u64,
    pub vector: u64,
    /// Ya está quieto en una parada de su proceso.
    parado: bool,
    /// La máscara de verdad mientras `sigtimedwait` destapa las que espera.
    pub mascara_real: Conjunto,
    /// `rax`, `rcx` y `r11` que dejó `rt_sigreturn`, para que no los pise la
    /// vuelta de la llamada.
    pub vuelta: Option<(u64, u64, u64)>,
}

/// La acción de `senal` en el proceso.
pub fn accion(p: &Proceso, senal: i32) -> Accion {
    let tabla = p.acciones.tomar().clone();
    let a = tabla.tomar().0.get(senal as usize).copied().unwrap_or_default();
    a
}

/// Con esa acción la señal no hace nada.
pub fn ignorada(a: &Accion, senal: i32) -> bool {
    a.manejador == 1 || a.manejador == 0 && matches!(senal, num::CHLD | num::URG | num::WINCH | num::CONT)
}

pub fn mascara(h: &Hilo) -> Conjunto {
    h.senales.tomar().mascara
}

fn tapa(h: &Hilo, senal: i32) -> bool {
    mascara(h).tiene(senal)
}

/// Manda una señal a un hilo. 0 en `senal` no manda nada.
pub fn a_hilo(h: &Arc<Hilo>, i: Info) -> Res<()> {
    enviar(&h.proceso, Some(h), i).map(|_| ())
}

/// Manda una señal a un proceso: la recibe cualquiera de sus hilos que no la tape.
pub fn a_proceso(p: &Arc<Proceso>, i: Info) -> Res<()> {
    enviar(p, None, i).map(|_| ())
}

/// A todos los de un grupo de procesos. `ESRCH` si no hay ninguno.
pub fn a_grupo(grupo: i32, i: Info) -> Res<()> {
    let procesos = TABLA.del_grupo(grupo);
    if procesos.is_empty() {
        return Err(Errno::ESRCH);
    }
    for p in procesos {
        a_proceso(&p, i)?;
    }
    Ok(())
}

/// Manda y dice si quedó en una cola (o mató). `false`: ignorada, ya pendiente
/// o sin nadie que la reciba.
pub fn enviar(p: &Arc<Proceso>, t: Option<&Arc<Hilo>>, i: Info) -> Res<bool> {
    let s = i.senal;
    if s == 0 {
        return Ok(false);
    }
    if !(1..=num::MAXIMA).contains(&s) {
        return Err(Errno::EINVAL);
    }
    if p.es_zombi() {
        return Ok(false);
    }
    if matches!(s, num::KILL | num::STOP) && espacios::protege(p, s, i.emisor) {
        return Ok(false);
    }
    if s == num::KILL {
        matar(p);
        return Ok(true);
    }
    if s == num::CONT {
        continuar(p);
    } else if PARADAS.tiene(s) {
        descartar(p, Conjunto::de(num::CONT));
    }
    // Sin hilos todavía (naciendo), queda en la cola del proceso.
    let (tapada, seguido) = t.cloned().or_else(|| p.hilo_principal()).map_or((false, false), |d| {
        let tapada = tapa(&d, s) || d.senales_internas.tomar().mascara_real.tiene(s);
        (tapada, d.depuracion.tomar().trazador.is_some())
    });
    if !tapada && !seguido && (ignorada(&accion(p, s), s) || s != num::STOP && espacios::protege(p, s, i.emisor)) {
        return Ok(false);
    }
    if !encolar(p, t, i)? {
        return Ok(false);
    }
    p.llegada.despertar(ev::LECTURA);
    match t {
        Some(h) => {
            if !tapa(h, s) {
                h.despertar();
            }
        }
        None => {
            if let Some(h) = elegir(p, s, None) {
                h.despertar();
            }
        }
    }
    Ok(true)
}

/// Cuántas esperan, contra `RLIMIT_SIGPENDING`.
fn cuantas_esperan(p: &Proceso) -> usize {
    let propias = p.pendientes.tomar().cola.len();
    p.hilos().iter().map(|h| h.senales.tomar().pendientes.cola.len()).fold(propias, usize::saturating_add)
}

/// Aunque el límite sea infinito, una cola no crece sin fin.
const MAXIMO_EN_COLA: u64 = 1 << 16;

fn encolar(p: &Arc<Proceso>, t: Option<&Arc<Hilo>>, mut i: Info) -> Res<bool> {
    // Quién la manda, como lo ve quien la recibe: el proceso y su usuario.
    if i.emisor != 0 && p.espacio.is_some() {
        i.datos[0] = i.datos[0] & !0xffff_ffff | u64::from(p.visto(i.emisor) as u32);
    }
    if i.emisor != 0
        && let Some(e) = p.hilo_principal().and_then(|d| d.credenciales().espacio.clone())
    {
        let uid = espacios::id_visto(Some(&e), espacios::Id::Uid, (i.datos[0] >> 32) as u32);
        i.datos[0] = i.datos[0] & 0xffff_ffff | u64::from(uid) << 32;
    }
    let tope = p.limites.tomar().0[limite::SENALES].0.min(MAXIMO_EN_COLA);
    let lleno = i.senal >= num::RTMIN && cuantas_esperan(p) as u64 >= tope;
    let meter = |cola: &mut Pendientes| -> Res<bool> {
        let esta = cola.conjunto().tiene(i.senal);
        if i.codigo == codigo::RELOJ {
            if cola.cola.iter().any(|e| e.codigo == codigo::RELOJ && e.datos[0] as u32 == i.datos[0] as u32) {
                return Ok(false);
            }
        } else if i.senal < num::RTMIN && esta {
            return Ok(false);
        }
        if lleno {
            if i.codigo != codigo::USUARIO {
                return Err(Errno::EAGAIN);
            }
            // `kill` llega aunque no quepa en la cola; se pierde quién la mandó.
            if esta {
                return Ok(false);
            }
        }
        cola.cola.try_reserve(1).map_err(|_| Errno::EAGAIN)?;
        cola.cola.push_back(i);
        Ok(true)
    };
    match t {
        Some(h) => meter(&mut h.senales.tomar().pendientes),
        None => meter(&mut p.pendientes.tomar()),
    }
}

/// Un hilo que no tape `senal`, el principal antes que otro.
fn elegir(p: &Proceso, senal: i32, excepto: Option<i32>) -> Option<Arc<Hilo>> {
    let mut hilos = p.hilos();
    hilos.sort_by_key(|h| h.tid != p.pid);
    hilos.into_iter().find(|h| Some(h.tid) != excepto && !h.debe_morir() && !tapa(h, senal))
}

/// El hilo termina: las de su proceso pasan a otro y, si era el único que
/// faltaba por pararse, se avisa la parada.
pub fn al_morir_hilo(h: &Hilo) {
    h.senales.tomar().mascara = Conjunto(u64::MAX);
    redirigir(h);
    let p = &h.proceso;
    let otros: Vec<Arc<Hilo>> = p.hilos().into_iter().filter(|o| o.tid != h.tid && !o.debe_morir()).collect();
    let completa = {
        let s = p.situacion.tomar();
        match *s {
            Situacion::Parado(senal) if !h.senales_internas.tomar().parado && !otros.is_empty() => {
                otros.iter().all(|o| o.senales_internas.tomar().parado).then_some(senal)
            }
            _ => None,
        }
    };
    if let Some(senal) = completa {
        p.parada_sin_ver.store(true, Ordering::SeqCst);
        avisar_padre(p, hijo::PARADO, senal);
    }
}

/// `h` dejó de poder recibir algunas de las de su proceso: que las mire otro.
pub fn redirigir(h: &Hilo) {
    let esperan = h.proceso.pendientes.tomar().conjunto();
    if esperan.0 == 0 {
        return;
    }
    let tapadas = if h.debe_morir() { Conjunto(u64::MAX) } else { mascara(h) };
    for s in 1..=num::MAXIMA {
        if esperan.tiene(s) && tapadas.tiene(s) {
            if let Some(o) = elegir(&h.proceso, s, Some(h.tid)) {
                o.despertar();
            }
        }
    }
}

/// Quita de todas las colas del proceso las de `cuales`.
pub fn descartar(p: &Proceso, cuales: Conjunto) {
    p.pendientes.tomar().cola.retain(|i| !cuales.tiene(i.senal));
    for h in p.hilos() {
        h.senales.tomar().pendientes.cola.retain(|i| !cuales.tiene(i.senal));
    }
}

/// `SIGKILL`: no se puede tapar ni atender.
fn matar(p: &Arc<Proceso>) {
    for h in p.hilos() {
        ptrace::al_matar(&h);
    }
    if let Some(h) = p.hilo_principal() {
        crate::procesos::fin::terminar_proceso(&h, num::KILL);
    }
    for h in p.hilos() {
        h.despertar();
    }
}

/// `SIGCONT`: se van las paradas pendientes y el proceso sigue, la tape o no.
fn continuar(p: &Arc<Proceso>) {
    descartar(p, PARADAS);
    let estaba = {
        let mut s = p.situacion.tomar();
        let parado = matches!(*s, Situacion::Parado(_));
        if parado {
            *s = Situacion::Vivo;
        }
        parado
    };
    for h in p.hilos() {
        ptrace::al_continuar(&h);
    }
    if estaba {
        p.parada_sin_ver.store(false, Ordering::SeqCst);
        p.continuo_sin_ver.store(true, Ordering::SeqCst);
        avisar_padre(p, hijo::CONTINUO, num::CONT);
        for h in p.hilos() {
            h.despertar();
        }
    }
}

/// `SIGCHLD` y aviso a `wait4` de que un hijo paró o siguió.
fn avisar_padre(p: &Proceso, codigo: i32, estado: i32) {
    let Some(padre) = TABLA.proceso(p.padre.load(Ordering::SeqCst)) else { return };
    if accion(&padre, num::CHLD).banderas & sa::NOCLDSTOP == 0 {
        let uid = p.hilo_principal().map_or(0, |h| h.credenciales().uid);
        // Con `SIGCHLD` en una cola llena, al padre le basta `hijos_cambiaron`.
        let _ = a_proceso(&padre, Info::de_hijo(num::CHLD, codigo, p.pid, uid, estado));
    }
    padre.hijos_cambiaron.despertar(ev::TODOS);
}

/// Ningún miembro tiene un padre de la misma sesión en otro grupo: nadie lo
/// podría continuar.
pub fn grupo_huerfano(grupo: i32) -> bool {
    TABLA.del_grupo(grupo).iter().filter(|p| !p.es_zombi()).all(|p| {
        TABLA.proceso(p.padre.load(Ordering::SeqCst)).is_none_or(|padre| {
            padre.grupo.load(Ordering::SeqCst) == grupo || padre.sesion.load(Ordering::SeqCst) != p.sesion.load(Ordering::SeqCst)
        })
    })
}

/// La acción predeterminada de parar.
fn parar_proceso(h: &Hilo, senal: i32) {
    let p = &h.proceso;
    let nuevo = {
        let mut s = p.situacion.tomar();
        let vivo = *s == Situacion::Vivo;
        if vivo {
            *s = Situacion::Parado(senal);
        }
        vivo
    };
    ptrace::al_parar(h);
    if nuevo {
        p.continuo_sin_ver.store(false, Ordering::SeqCst);
        for o in p.hilos().iter().filter(|o| o.tid != h.tid) {
            ptrace::al_parar(o);
            o.despertar();
        }
    }
}

/// Quieto mientras su proceso esté parado. El último en llegar avisa al padre.
fn estacionar(h: &Hilo) {
    let p = &h.proceso;
    let hilos = p.hilos();
    let completa = {
        let s = p.situacion.tomar();
        let Situacion::Parado(senal) = *s else { return };
        h.senales_internas.tomar().parado = true;
        hilos.iter().all(|o| o.debe_morir() || o.senales_internas.tomar().parado).then_some(senal)
    };
    if let Some(senal) = completa {
        p.parada_sin_ver.store(true, Ordering::SeqCst);
        avisar_padre(p, hijo::PARADO, senal);
    }
    loop {
        h.timbre.limpiar();
        // Quien lo empieza a seguir lo saca de aquí.
        let seguido = h.depuracion.tomar().trazador.is_some();
        if h.debe_morir() || seguido || !matches!(*p.situacion.tomar(), Situacion::Parado(_)) {
            break;
        }
        h.timbre.dormir(None);
    }
    h.senales_internas.tomar().parado = false;
}

/// Hay una señal sin tapar y sin ignorar, o una parada, para este hilo.
pub fn hay_por_atender(h: &Hilo) -> bool {
    if h.debe_morir() {
        return true;
    }
    let (seguido, interrumpido, grupo_visto) = ptrace::situacion(h);
    if interrumpido {
        return true;
    }
    if !(seguido && grupo_visto) && matches!(*h.proceso.situacion.tomar(), Situacion::Parado(_)) {
        return true;
    }
    let (tapadas, propias) = {
        let s = h.senales.tomar();
        (s.mascara, s.pendientes.conjunto())
    };
    let esperan = Conjunto(propias.con(h.proceso.pendientes.tomar().conjunto()).0 & tapadas.resto().0);
    if esperan.0 == 0 {
        return false;
    }
    seguido || (1..=num::MAXIMA).any(|s| esperan.tiene(s) && !ignorada(&accion(&h.proceso, s), s))
}

/// Saca la siguiente de `cuales`: las de instrucciones, las del hilo y las del proceso.
fn sacar(h: &Hilo, cuales: Conjunto) -> Option<Info> {
    let propia = {
        let mut s = h.senales.tomar();
        let cola = &mut s.pendientes;
        match cola.cola.iter().position(|i| i.codigo > 0 && SINCRONAS.tiene(i.senal) && cuales.tiene(i.senal)) {
            Some(n) => cola.cola.remove(n),
            None => cola.sacar(cuales),
        }
    };
    let mut i = match propia {
        Some(i) => i,
        None => h.proceso.pendientes.tomar().sacar(cuales)?,
    };
    if i.codigo == codigo::RELOJ {
        relojes::al_sacar(&h.proceso, &mut i);
    }
    Some(i)
}

/// Toma una señal pendiente de `cuales` sin entregarla (`signalfd`, `sigwait`).
pub fn tomar(h: &Hilo, cuales: Conjunto) -> Option<Info> {
    sacar(h, cuales.tapable())
}

/// Despierta cuando llega una señal al proceso o a uno de sus hilos.
pub fn cola(h: &Hilo) -> &Cola {
    &h.proceso.llegada
}

/// Cambia la máscara del hilo.
pub fn poner_mascara(h: &Hilo, nueva: Conjunto) {
    h.senales.tomar().mascara = nueva.tapable();
    h.mirar.store(true, Ordering::SeqCst);
    redirigir(h);
}

/// Lee un `sigset_t` del programa, lo pone y deja la máscara de antes en
/// `mascara_guardada` para reponerla al volver (`sigsuspend`, `ppoll`,
/// `pselect`, `epoll_pwait`).
pub fn con_mascara(h: &Hilo, dir: u64, largo: u64) -> Res<()> {
    if largo != 8 {
        return Err(Errno::EINVAL);
    }
    let nueva = Conjunto(usuario::leer::<u64>(dir)?);
    let actual = mascara(h);
    // SEGURIDAD: en el propio hilo, atendiendo su llamada; sin otra referencia.
    unsafe { h.propio() }.mascara_guardada.get_or_insert(actual);
    poner_mascara(h, nueva);
    Ok(())
}

/// Una señal que el propio hilo no puede dejar de recibir (un fallo, `seccomp`,
/// un marco falso): si la tapa o la ignora, vuelve a lo predeterminado y se
/// destapa. La entrega el `antes_de_volver` que sigue.
pub fn forzar(h: &Hilo, i: Info) {
    let s = i.senal;
    if !(1..=num::MAXIMA).contains(&s) {
        return;
    }
    if s == num::KILL {
        matar(&h.proceso);
        return;
    }
    let tabla = h.proceso.acciones.tomar().clone();
    let tapada = tapa(h, s);
    {
        let mut a = tabla.tomar();
        if tapada || a.0[s as usize].manejador == 1 {
            a.0[s as usize].manejador = 0;
        }
    }
    {
        let mut hilo = h.senales.tomar();
        hilo.mascara = Conjunto(hilo.mascara.0 & !Conjunto::de(s).0);
        hilo.pendientes.cola.retain(|e| e.senal != s);
        hilo.pendientes.cola.push_front(i);
    }
    h.mirar.store(true, Ordering::SeqCst);
    h.proceso.llegada.despertar(ev::LECTURA);
}

/// Lo que `execve` cambia de las señales: manejadores a lo predeterminado, sin
/// pila alterna y sin los relojes de `timer_create`.
pub fn al_ejecutar(h: &Hilo) {
    let vieja = h.proceso.acciones.tomar().clone();
    let mut nuevas = vieja.tomar().clone();
    // Lo ignorado sigue ignorado; banderas y máscara se borran siempre, también
    // las de una acción que ya era la predeterminada.
    for a in nuevas.0.iter_mut() {
        *a = Accion { manejador: u64::from(a.manejador == 1), ..Accion::default() };
    }
    // Deja de compartirlas con quien las tenía (`CLONE_SIGHAND`).
    *h.proceso.acciones.tomar() = Arc::new(Mutex::new(nuevas));
    h.senales.tomar().pila = PilaAlterna::default();
    *h.senales_internas.tomar() = Internas::default();
    relojes::al_ejecutar(&h.proceso);
}
