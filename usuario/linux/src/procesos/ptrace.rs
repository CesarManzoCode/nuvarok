//! `ptrace`: seguir y mirar a otro programa.
//!
//! Todo ocurre en la personalidad: el seguido se para él mismo (`detener`),
//! dormido aquí, y mientras tanto quien lo sigue lee y cambia sus registros,
//! su memoria y su estado vectorial. Para salir de la parada necesita el
//! candado de su `depuracion`; con él tomado, nadie más toca `propio`.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use biblioteca::sinc::Mutex;
use comun::llamadas::{HUESPED_DEPURACION, RegistrosDepuracion};

use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::espera::ev;
use crate::hilo::{EstadoPropio, Hilo};
use crate::proceso::{Proceso, Situacion, TABLA};
use crate::senales::entrega::{BANDERAS_PROPIAS, CS, FIN_CANONICO, SS, Vectorial};
use crate::senales::{self, Conjunto, Info, a_hilo, a_proceso, accion, codigo, forzar, hijo, num, poner_mascara, sa};
use crate::usuario;

/// `PTRACE_*`.
mod pedir {
    pub const TRACEME: u64 = 0;
    pub const PEEKTEXT: u64 = 1;
    pub const PEEKDATA: u64 = 2;
    pub const PEEKUSER: u64 = 3;
    pub const POKETEXT: u64 = 4;
    pub const POKEDATA: u64 = 5;
    pub const POKEUSER: u64 = 6;
    pub const CONT: u64 = 7;
    pub const KILL: u64 = 8;
    pub const SINGLESTEP: u64 = 9;
    pub const GETREGS: u64 = 12;
    pub const SETREGS: u64 = 13;
    pub const GETFPREGS: u64 = 14;
    pub const SETFPREGS: u64 = 15;
    pub const ATTACH: u64 = 16;
    pub const DETACH: u64 = 17;
    pub const SYSCALL: u64 = 24;
    pub const ARCH_PRCTL: u64 = 30;
    pub const SYSEMU: u64 = 31;
    pub const SYSEMU_SINGLESTEP: u64 = 32;
    pub const SETOPTIONS: u64 = 0x4200;
    pub const GETEVENTMSG: u64 = 0x4201;
    pub const GETSIGINFO: u64 = 0x4202;
    pub const SETSIGINFO: u64 = 0x4203;
    pub const GETREGSET: u64 = 0x4204;
    pub const SETREGSET: u64 = 0x4205;
    pub const SEIZE: u64 = 0x4206;
    pub const INTERRUPT: u64 = 0x4207;
    pub const LISTEN: u64 = 0x4208;
    pub const PEEKSIGINFO: u64 = 0x4209;
    pub const GETSIGMASK: u64 = 0x420a;
    pub const SETSIGMASK: u64 = 0x420b;
    pub const GET_SYSCALL_INFO: u64 = 0x420e;
    pub const GET_RSEQ_CONFIGURATION: u64 = 0x420f;
}

/// `PTRACE_O_*`; las de eventos son `1 << PTRACE_EVENT_*`.
mod opcion {
    pub const SYSGOOD: u32 = 1;
    pub const EXEC: u32 = 1 << 4;
    pub const VFORK_DONE: u32 = 1 << 5;
    pub const EXIT: u32 = 1 << 6;
    pub const SECCOMP: u32 = 1 << 7;
    pub const EXITKILL: u32 = 1 << 20;
    pub const TODAS: u32 = 0xff | EXITKILL;
}

/// `PTRACE_EVENT_*`.
mod suceso {
    pub const FORK: u32 = 1;
    pub const VFORK: u32 = 2;
    pub const CLONE: u32 = 3;
    pub const EXEC: u32 = 4;
    pub const VFORK_DONE: u32 = 5;
    pub const EXIT: u32 = 6;
    pub const SECCOMP: u32 = 7;
    pub const STOP: u32 = 128;
}

const CLONE_PTRACE: u64 = 0x2000;
const CLONE_VFORK: u64 = 0x4000;
const CLONE_UNTRACED: u64 = 0x0080_0000;
/// `TF`, la bandera de paso a paso.
const TF: u64 = 0x100;

/// Hasta dónde sigue al reanudarlo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Modo {
    #[default]
    Correr,
    Llamada,
    Paso,
    Sysemu,
    SysemuPaso,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clase {
    Senal,
    Grupo,
    Entrada,
    Salida,
    Suceso(u32),
}

#[derive(Debug)]
struct Parada {
    /// Como lo da `wait4`.
    estado: i32,
    clase: Clase,
    /// Ya se recogió con `wait`.
    visto: bool,
}

/// Lo que un hilo tiene de su depurador.
#[derive(Debug, Default)]
pub struct Depuracion {
    /// Quién lo sigue (`tid`), si alguien.
    pub trazador: Option<i32>,
    con_seize: bool,
    opciones: u32,
    parada: Option<Parada>,
    /// La señal con que lo reanudan; hasta que sale de la parada.
    orden: Option<i32>,
    modo: Modo,
    interrumpir: bool,
    escuchando: bool,
    continuado: bool,
    grupo_visto: bool,
    matado: bool,
    /// Debe parar a la salida de la llamada en curso.
    en_llamada: bool,
    paso_en_llamada: bool,
    /// El `TF` lo puso el depurador, no el programa.
    paso_puesto: bool,
    numero: i64,
    /// El `tid` de antes de un `exec` por avisar.
    ejecutado: Option<i32>,
    mensaje: u64,
    info: Info,
    /// Su estado vectorial mientras está parado.
    vectorial: Option<Vectorial>,
    vectorial_cambiado: bool,
}

/// Un seguido que terminó y cuyo final espera quien lo seguía.
struct Ido {
    trazador: i32,
    tid: i32,
    grupo: i32,
    estado: i32,
    uid: u32,
    /// Donde sigue teniendo número hasta que lo recojan, si era un hilo suelto.
    espacio: Option<Arc<super::espacios::EspacioPid>>,
}

static IDOS: Mutex<Vec<Ido>> = Mutex::new(Vec::new());

// ---------------------------------------------------------------------------
// La parada
// ---------------------------------------------------------------------------

fn seguido(h: &Hilo) -> bool {
    h.depuracion.tomar().trazador.is_some()
}

/// El proceso de quien sigue a `t`.
fn proceso_del_trazador(t: &Hilo) -> Option<Arc<Proceso>> {
    let tid = t.depuracion.tomar().trazador?;
    TABLA.hilo(tid).map(|x| x.proceso.clone())
}

fn avisar_proceso(p: &Arc<Proceso>, tid: i32, uid: u32, cod: i32, estado: i32) {
    if accion(p, num::CHLD).banderas & sa::NOCLDSTOP == 0 {
        // Con la cola llena le basta `hijos_cambiaron`.
        let _ = a_proceso(p, Info::de_hijo(num::CHLD, cod, tid, uid, estado));
    }
    p.hijos_cambiaron.despertar(ev::TODOS);
}

fn estado_de_parada(senal: i32, suceso: u32) -> i32 {
    (suceso as i32) << 16 | senal << 8 | 0x7f
}

fn info_de_suceso(h: &Hilo, senal: i32, suceso: u32) -> Info {
    Info::de_proceso(senal, (suceso as i32) << 8 | senal, h.tid, h.credenciales().uid)
}

/// Para el hilo (que es el que llama) hasta que quien lo sigue lo reanude, y
/// devuelve la señal con que lo hizo. En las paradas que no son de señal, esa
/// señal se le manda.
fn detener(h: &Hilo, clase: Clase, estado: i32, info: Info) -> i32 {
    let mut copia = Some(Vectorial::guardar());
    let propia = if clase == Clase::Senal { info.senal } else { 0 };
    let trazador = {
        let mut d = h.depuracion.tomar();
        let Some(t) = d.trazador else { return propia };
        d.parada = Some(Parada { estado, clase, visto: false });
        d.orden = None;
        d.info = info;
        d.vectorial = copia.take();
        d.vectorial_cambiado = false;
        d.escuchando = false;
        d.continuado = false;
        t
    };
    let uid = h.credenciales().uid;
    let avisar = |estado: i32| {
        if let Some(t) = TABLA.hilo(trazador) {
            avisar_proceso(&t.proceso, h.tid, uid, hijo::ATRAPADO, estado >> 8 & 0xff);
        }
    };
    avisar(estado);
    let (senal, cambiado) = loop {
        h.timbre.limpiar();
        // La parada de salida (`PTRACE_EVENT_EXIT`) ocurre ya muriendo.
        let muere = h.debe_morir() && clase != Clase::Suceso(suceso::EXIT);
        let mut d = h.depuracion.tomar();
        if d.matado || muere || d.trazador.is_none() || d.orden.is_some() {
            let senal = d.orden.take().unwrap_or(propia);
            d.parada = None;
            d.escuchando = false;
            let vectorial = d.vectorial.take().filter(|_| d.vectorial_cambiado);
            break (senal, vectorial);
        }
        // `LISTEN`: sigue parado, pero avisa de lo que le pase.
        if d.escuchando && (d.continuado || d.interrumpir) {
            d.escuchando = false;
            d.continuado = false;
            d.interrumpir = false;
            let nuevo = estado_de_parada(num::TRAP, suceso::STOP);
            d.parada = Some(Parada { estado: nuevo, clase: Clase::Grupo, visto: false });
            drop(d);
            avisar(nuevo);
            continue;
        }
        drop(d);
        h.timbre.dormir(None);
    };
    if let Some(mut v) = cambiado {
        v.cargar();
    }
    if clase != Clase::Senal && senal != 0 && !h.debe_morir() {
        if let Some(yo) = TABLA.hilo(h.tid) {
            let pid = TABLA.hilo(trazador).map_or(0, |t| t.proceso.pid);
            // El número ya se comprobó al reanudar.
            let _ = a_hilo(&yo, Info::de_proceso(senal, codigo::USUARIO, pid, uid));
        }
    }
    senal
}

/// El número `tid` como lo ve quien sigue a `h`.
fn visto_por_el_trazador(h: &Hilo, tid: i32) -> u64 {
    proceso_del_trazador(h).map_or(tid, |p| p.visto(tid)) as u64
}

fn avisar_suceso(h: &Hilo, cual: u32, mensaje: u64) {
    h.depuracion.tomar().mensaje = mensaje;
    detener(h, Clase::Suceso(cual), estado_de_parada(num::TRAP, cual), info_de_suceso(h, num::TRAP, cual));
}

// ---------------------------------------------------------------------------
// Lo que pide `senales`
// ---------------------------------------------------------------------------

/// (lo siguen, tiene un `INTERRUPT` pendiente, ya informó la parada de grupo).
pub fn situacion(h: &Hilo) -> (bool, bool, bool) {
    let d = h.depuracion.tomar();
    (d.trazador.is_some(), d.trazador.is_some() && d.interrumpir, d.grupo_visto)
}

/// `PTRACE_INTERRUPT` (y el primer alto de un hijo seguido con `SEIZE`).
pub fn parar_si_toca(h: &Hilo) -> bool {
    {
        let mut d = h.depuracion.tomar();
        if d.trazador.is_none() || !d.interrumpir {
            return false;
        }
        d.interrumpir = false;
    }
    let senal = match *h.proceso.situacion.tomar() {
        Situacion::Parado(s) => s,
        _ => num::TRAP,
    };
    let estado = estado_de_parada(senal, suceso::STOP);
    detener(h, Clase::Suceso(suceso::STOP), estado, info_de_suceso(h, senal, suceso::STOP));
    true
}

/// La parada de grupo de un seguido.
pub fn parada_de_grupo(h: &Hilo, senal: i32) {
    let con_seize = {
        let mut d = h.depuracion.tomar();
        d.grupo_visto = true;
        d.con_seize
    };
    let cual = if con_seize { suceso::STOP } else { 0 };
    detener(h, Clase::Grupo, estado_de_parada(senal, cual), info_de_suceso(h, senal, cual));
}

/// El proceso vuelve a pararse: hay que informarlo otra vez.
pub fn al_parar(h: &Hilo) {
    h.depuracion.tomar().grupo_visto = false;
}

/// La parada de entrega de señal. `None`: quien lo sigue se la quitó.
pub fn parada_por_senal(h: &Hilo, i: Info) -> Option<Info> {
    if i.senal == num::KILL || !seguido(h) {
        return Some(i);
    }
    let trazador = proceso_del_trazador(h).map_or(0, |p| p.pid);
    let nueva = detener(h, Clase::Senal, estado_de_parada(i.senal, 0), i);
    if h.debe_morir() || nueva == 0 {
        return None;
    }
    let puesta = h.depuracion.tomar().info;
    Some(if nueva == puesta.senal {
        puesta
    } else {
        Info::de_proceso(nueva, codigo::USUARIO, trazador, h.credenciales().uid)
    })
}

/// Un `#DB`: `true` si era un paso del depurador.
pub fn al_depurar(h: &Hilo) -> bool {
    let mut d = h.depuracion.tomar();
    let paso = d.trazador.is_some() && matches!(d.modo, Modo::Paso | Modo::SysemuPaso);
    if d.paso_puesto {
        d.paso_puesto = false;
        // SEGURIDAD: en el propio hilo, atendiendo su excepción.
        unsafe { h.propio() }.huesped.registros.rflags &= !TF;
    }
    paso
}

/// Las banderas que se guardan en un marco: sin el `TF` del depurador.
pub fn sin_paso(h: &Hilo, rflags: u64) -> u64 {
    if h.depuracion.tomar().paso_puesto { rflags & !TF } else { rflags }
}

/// Paso a paso por una señal con manejador: para antes de su primera instrucción.
pub fn tras_marco(h: &Hilo, rip: u64) {
    let paso = {
        let d = h.depuracion.tomar();
        d.trazador.is_some() && d.modo == Modo::Paso
    };
    if paso {
        forzar(h, Info::de_fallo(num::TRAP, 1, rip));
    }
}

pub fn al_matar(h: &Hilo) {
    h.depuracion.tomar().matado = true;
}

pub fn al_continuar(h: &Hilo) {
    {
        let mut d = h.depuracion.tomar();
        d.continuado = true;
        d.grupo_visto = false;
    }
    h.timbre.tocar();
}

/// Las paradas que se informan al volver de una llamada: `exec`, la salida de
/// la llamada y el paso a paso sobre ella. Lo llama `antes_de_volver`.
pub fn al_volver(h: &Hilo) {
    let (ejecutado, numero, opciones, con_seize) = {
        let mut d = h.depuracion.tomar();
        if d.trazador.is_none() {
            return;
        }
        (d.ejecutado.take(), d.numero, d.opciones, d.con_seize)
    };
    if let Some(antes) = ejecutado {
        // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
        unsafe { h.propio() }.llamada = numero;
        if opciones & opcion::EXEC != 0 {
            avisar_suceso(h, suceso::EXEC, antes as u64);
        } else if !con_seize {
            if let Some(yo) = TABLA.hilo(h.tid) {
                // `SIGTRAP` siempre es un número válido.
                let _ = a_hilo(&yo, Info::de_proceso(num::TRAP, codigo::USUARIO, h.proceso.pid, h.credenciales().uid));
            }
        }
    }
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    let llamada = unsafe { h.propio() }.llamada;
    let salida = {
        let mut d = h.depuracion.tomar();
        let salida = d.en_llamada || d.modo == Modo::Llamada && llamada >= 0;
        d.en_llamada = false;
        salida
    };
    if salida {
        let marca = if opciones & opcion::SYSGOOD != 0 { 0x80 } else { 0 };
        let info = Info::de_proceso(num::TRAP, num::TRAP | marca, h.tid, h.credenciales().uid);
        detener(h, Clase::Salida, estado_de_parada(num::TRAP | marca, 0), info);
    }
    let paso = {
        let mut d = h.depuracion.tomar();
        let paso = d.paso_en_llamada && d.modo == Modo::Paso;
        d.paso_en_llamada = false;
        paso
    };
    if paso {
        // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
        let rip = unsafe { h.propio() }.huesped.registros.rip;
        forzar(h, Info::de_fallo(num::TRAP, 1, rip)); // TRAP_BRKPT
    }
}

// ---------------------------------------------------------------------------
// Ganchos de las otras partes
// ---------------------------------------------------------------------------

/// Antes de atender una llamada (`bucle`), con su número en `llamada`. `false`:
/// no se atiende y `rax` ya tiene el resultado. Con `true`, el número se vuelve
/// a leer de `llamada` y los argumentos de los registros: pueden haber cambiado.
pub fn entrada_llamada(h: &Hilo) -> bool {
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    let numero = unsafe { h.propio() }.llamada;
    let (modo, opciones) = {
        let mut d = h.depuracion.tomar();
        if d.trazador.is_none() {
            return true;
        }
        d.en_llamada = false;
        d.numero = numero;
        (d.modo, d.opciones)
    };
    match modo {
        Modo::Correr => true,
        Modo::Paso => {
            h.depuracion.tomar().paso_en_llamada = true;
            h.mirar.store(true, Ordering::SeqCst);
            true
        }
        Modo::Llamada | Modo::Sysemu | Modo::SysemuPaso => {
            // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
            unsafe { h.propio() }.huesped.registros.rax = -(Errno::ENOSYS.0 as i64) as u64;
            let marca = if opciones & opcion::SYSGOOD != 0 { 0x80 } else { 0 };
            let info = Info::de_proceso(num::TRAP, num::TRAP | marca, h.tid, h.credenciales().uid);
            detener(h, Clase::Entrada, estado_de_parada(num::TRAP | marca, 0), info);
            // SEGURIDAD: ya fuera de la parada, en el propio hilo.
            let numero = unsafe { h.propio() }.llamada;
            let mut d = h.depuracion.tomar();
            d.numero = numero;
            if modo != Modo::Llamada {
                return false;
            }
            match d.modo {
                Modo::Llamada => d.en_llamada = true,
                Modo::Paso => d.paso_en_llamada = true,
                _ => {}
            }
            h.mirar.store(true, Ordering::SeqCst);
            numero >= 0 && !h.debe_morir()
        }
    }
}

/// Las opciones de `HuespedEntrar` que pide el depurador (puntos de ruptura del
/// procesador).
pub fn opciones_huesped(h: &Hilo) -> u32 {
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    if unsafe { h.propio() }.huesped.depuracion.dr7 & 0xff != 0 { HUESPED_DEPURACION } else { 0 }
}

fn clase_de_nacimiento(banderas: u64, senal_salida: i32) -> u32 {
    if banderas & CLONE_VFORK != 0 {
        suceso::VFORK
    } else if senal_salida == num::CHLD {
        suceso::FORK
    } else {
        suceso::CLONE
    }
}

/// Al crear un hijo o un hilo (`nacer`), siempre y antes de arrancarlo: queda
/// seguido por quien sigue al padre si así se pidió.
pub fn preparar_hijo(padre: &Hilo, nuevo: &Hilo, banderas: u64, senal_salida: i32) {
    // Todo hilo nuevo mira antes de entrar: puede haber una señal de su
    // proceso esperando o una parada en curso.
    nuevo.mirar.store(true, Ordering::SeqCst);
    let (trazador, opciones, con_seize) = {
        let d = padre.depuracion.tomar();
        (d.trazador, d.opciones, d.con_seize)
    };
    let pedido = opciones & 1 << clase_de_nacimiento(banderas, senal_salida) != 0;
    if trazador.is_none() || banderas & CLONE_UNTRACED != 0 || !pedido && banderas & CLONE_PTRACE == 0 {
        return;
    }
    {
        let mut d = nuevo.depuracion.tomar();
        d.trazador = trazador;
        d.opciones = opciones;
        d.con_seize = con_seize;
        d.interrumpir = con_seize;
    }
    if !con_seize {
        nuevo.senales.tomar().pendientes.cola.push_back(Info::del_sistema(num::STOP));
    }
    // SEGURIDAD: el hijo aún no corre; solo quien lo crea llega a él.
    unsafe { nuevo.propio() }.huesped.depuracion = Default::default();
}

/// El padre, con el hijo ya arrancado: `PTRACE_EVENT_FORK`, `VFORK` o `CLONE`.
pub fn hijo_nacido(padre: &Hilo, tid_hijo: i32, banderas: u64, senal_salida: i32) {
    let cual = clase_de_nacimiento(banderas, senal_salida);
    let toca = {
        let d = padre.depuracion.tomar();
        d.trazador.is_some() && d.opciones & 1 << cual != 0 && banderas & CLONE_UNTRACED == 0
    };
    if toca {
        avisar_suceso(padre, cual, visto_por_el_trazador(padre, tid_hijo));
    }
}

/// El padre de un `vfork`, cuando el hijo ya soltó su memoria.
pub fn vfork_hecho(padre: &Hilo, tid_hijo: i32) {
    let toca = {
        let d = padre.depuracion.tomar();
        d.trazador.is_some() && d.opciones & opcion::VFORK_DONE != 0
    };
    if toca {
        avisar_suceso(padre, suceso::VFORK_DONE, visto_por_el_trazador(padre, tid_hijo));
    }
}

/// `execve` ya no puede fallar (`carga`): se avisa en el próximo
/// `antes_de_volver`, que corre en el hilo del núcleo nuevo.
pub fn al_ejecutar(h: &Hilo, tid_anterior: i32) {
    let mut d = h.depuracion.tomar();
    if d.trazador.is_some() {
        d.ejecutado = Some(tid_anterior);
        d.paso_puesto = false;
        h.mirar.store(true, Ordering::SeqCst);
    }
}

/// El hilo va a terminar (`fin`, aún con su memoria): `PTRACE_EVENT_EXIT`.
pub fn evento_salida(h: &Hilo, estado: i32) {
    let toca = {
        let d = h.depuracion.tomar();
        d.trazador.is_some() && d.opciones & opcion::EXIT != 0 && !d.matado
    };
    if toca {
        avisar_suceso(h, suceso::EXIT, estado as u32 as u64);
    }
}

/// El hilo terminó (`fin`), con el estado de `wait4`: se informa a quien lo
/// seguía, se sueltan los que él seguía y sus señales pasan a otro hilo.
pub fn al_morir_hilo(h: &Hilo, estado: i32) {
    let trazador = proceso_del_trazador(h);
    h.depuracion.tomar().trazador = None;
    let uid = h.credenciales().uid;
    if let Some(t) = trazador {
        // El líder seguido por su padre lo recoge el `wait` de siempre.
        if h.tid != h.proceso.pid || h.proceso.padre.load(Ordering::SeqCst) != t.pid {
            let grupo = h.proceso.grupo.load(Ordering::SeqCst);
            let espacio = h.proceso.espacio.clone().filter(|_| h.tid != h.proceso.pid);
            IDOS.tomar().push(Ido { trazador: t.pid, tid: h.tid, grupo, estado, uid, espacio });
            let (cod, valor) = if estado & 0x7f == 0 { (hijo::SALIO, estado >> 8) } else { (hijo::MATADO, estado & 0x7f) };
            avisar_proceso(&t, h.tid, uid, cod, valor);
        }
    }
    for p in TABLA.todos() {
        for o in p.hilos() {
            let (suyo, mata) = {
                let mut d = o.depuracion.tomar();
                let suyo = d.trazador == Some(h.tid);
                let mata = suyo && d.opciones & opcion::EXITKILL != 0;
                if suyo {
                    soltar(&mut d, 0);
                }
                (suyo, mata)
            };
            if suyo {
                if mata {
                    // `SIGKILL` siempre es un número válido.
                    let _ = a_proceso(&p, Info::del_sistema(num::KILL));
                }
                o.mirar.store(true, Ordering::SeqCst);
                o.timbre.tocar();
            }
        }
    }
    if h.proceso.hilos().iter().all(|o| o.tid == h.tid) {
        IDOS.tomar().retain(|i| i.trazador != h.proceso.pid);
    }
    senales::al_morir_hilo(h);
}

/// El final del hilo `tid` espera a quien lo seguía.
pub fn espera_final(tid: i32) -> bool {
    IDOS.tomar().iter().any(|i| i.tid == tid)
}

/// Lo que `wait4` y `waitid` recogen de un seguido.
pub struct Recogido {
    /// Su número como lo ve quien lo recoge.
    pub visto: i32,
    pub estado: i32,
    pub uid: u32,
}

/// Una parada o un final de los que sigue el proceso de `h`, entre los que
/// acepte `quien(tid, grupo)`. `wait` lo mira antes que a sus hijos; con
/// `consumir` en falso (`WNOWAIT`) queda para otra vez.
pub fn recoger(h: &Hilo, quien: &dyn Fn(i32, i32) -> bool, consumir: bool) -> Option<Recogido> {
    let mio = h.proceso.pid;
    {
        let mut idos = IDOS.tomar();
        if let Some(n) = idos.iter().position(|i| i.trazador == mio && quien(i.tid, i.grupo)) {
            let r = Recogido { visto: h.visto(idos[n].tid), estado: idos[n].estado, uid: idos[n].uid };
            if consumir {
                let ido = idos.remove(n);
                if let Some(e) = &ido.espacio {
                    e.olvidar(ido.tid);
                }
            }
            return Some(r);
        }
    }
    for p in TABLA.todos() {
        for t in p.hilos() {
            if !proceso_del_trazador(&t).is_some_and(|x| x.pid == mio) || !quien(t.tid, p.grupo.load(Ordering::SeqCst)) {
                continue;
            }
            let estado = {
                let mut d = t.depuracion.tomar();
                match d.parada.as_mut() {
                    Some(parada) if !parada.visto => {
                        parada.visto = consumir;
                        Some(parada.estado)
                    }
                    _ => None,
                }
            };
            if let Some(estado) = estado {
                return Some(Recogido { visto: h.visto(t.tid), estado, uid: t.credenciales().uid });
            }
        }
    }
    None
}

/// Sigue a alguno que `quien` acepte: `wait` no da `ECHILD`.
pub fn hay_trazados(h: &Hilo, quien: &dyn Fn(i32, i32) -> bool) -> bool {
    let mio = h.proceso.pid;
    if IDOS.tomar().iter().any(|i| i.trazador == mio && quien(i.tid, i.grupo)) {
        return true;
    }
    TABLA.todos().iter().any(|p| {
        let grupo = p.grupo.load(Ordering::SeqCst);
        p.hilos().iter().any(|t| quien(t.tid, grupo) && proceso_del_trazador(t).is_some_and(|x| x.pid == mio))
    })
}

/// `SECCOMP_RET_TRACE`. `false`: nadie lo pidió (la llamada da `ENOSYS`). Con
/// `true`, se vuelven a leer número y argumentos.
pub fn seccomp(h: &Hilo, dato: u16) -> bool {
    let toca = {
        let d = h.depuracion.tomar();
        d.trazador.is_some() && d.opciones & opcion::SECCOMP != 0
    };
    if toca {
        avisar_suceso(h, suceso::SECCOMP, dato as u64);
    }
    toca
}

// ---------------------------------------------------------------------------
// La llamada `ptrace`
// ---------------------------------------------------------------------------

pub fn atender(h: &Hilo, _n: u64, a: &Args) -> Res {
    let [pedido, pid, dir, dato, ..] = *a;
    let pid = pid as i32;
    match pedido {
        pedir::TRACEME => seguirme(h),
        pedir::ATTACH | pedir::SEIZE => atar(h, pid, dir, dato, pedido == pedir::SEIZE),
        _ => {
            let t = TABLA.hilo(h.global(pid)?).ok_or(Errno::ESRCH)?;
            if !proceso_del_trazador(&t).is_some_and(|p| p.pid == h.proceso.pid) {
                return Err(Errno::ESRCH);
            }
            sobre_seguido(h, &t, pedido, dir, dato)
        }
    }
}

fn seguirme(h: &Hilo) -> Res {
    let padre = TABLA.proceso(h.proceso.padre.load(Ordering::SeqCst)).and_then(|p| p.hilo_principal()).ok_or(Errno::EPERM)?;
    if !super::landlock::alcanza(&padre, h) || !super::yama::deja_seguirse(&padre, h) {
        return Err(Errno::EPERM);
    }
    let mut d = h.depuracion.tomar();
    if d.trazador.is_some() {
        return Err(Errno::EPERM);
    }
    *d = Depuracion { trazador: Some(padre.tid), ..Depuracion::default() };
    Ok(0)
}

fn atar(h: &Hilo, pid: i32, dir: u64, opciones: u64, con_seize: bool) -> Res {
    if con_seize && (dir != 0 || opciones & !(opcion::TODAS as u64) != 0) {
        return Err(Errno::EIO);
    }
    let t = TABLA.hilo(h.global(pid)?).ok_or(Errno::ESRCH)?;
    if t.proceso.pid == h.proceso.pid || t.proceso.es_zombi() {
        return Err(Errno::EPERM);
    }
    let (c, o) = (h.credenciales(), t.credenciales());
    let igual = [o.uid, o.euid, o.suid].iter().all(|u| *u == c.uid)
        && [o.gid, o.egid, o.sgid].iter().all(|g| *g == c.gid)
        && t.proceso.volcable.load(Ordering::SeqCst) != 0;
    // CAP_SYS_PTRACE.
    let puede = igual && super::espacios::alcanza(&c, &o) || super::espacios::puede_sobre(&c, o.espacio.as_ref(), 19);
    if !puede || !super::landlock::alcanza(h, &t) || !super::yama::deja(h, &t) {
        return Err(Errno::EPERM);
    }
    {
        let mut d = t.depuracion.tomar();
        if d.trazador.is_some() {
            return Err(Errno::EPERM);
        }
        *d = Depuracion {
            trazador: Some(h.tid),
            con_seize,
            opciones: if con_seize { opciones as u32 } else { 0 },
            ..Depuracion::default()
        };
    }
    if con_seize {
        // Si ya estaba parado, informa su parada de grupo.
        if matches!(*t.proceso.situacion.tomar(), Situacion::Parado(_)) {
            t.despertar();
        }
    } else {
        a_hilo(&t, Info::de_proceso(num::STOP, codigo::USUARIO, h.proceso.pid, c.uid))?;
        t.despertar();
    }
    Ok(0)
}

/// Lo deja de seguir y, si está parado, lo reanuda con `senal`.
fn soltar(d: &mut Depuracion, senal: i32) {
    let parada = d.parada.take();
    let vectorial = d.vectorial.take();
    *d = Depuracion {
        orden: parada.is_some().then_some(senal),
        vectorial,
        vectorial_cambiado: d.vectorial_cambiado,
        parada,
        info: d.info,
        ..Depuracion::default()
    };
}

/// Toca los registros del seguido, que está parado y no puede salir de la
/// parada mientras `f` corre.
fn con_parado<R>(t: &Hilo, f: impl FnOnce(&mut Depuracion, &mut EstadoPropio) -> Res<R>) -> Res<R> {
    let mut d = t.depuracion.tomar();
    if d.parada.is_none() || d.orden.is_some() || d.escuchando {
        return Err(Errno::ESRCH);
    }
    // SEGURIDAD: está dormido en `detener`, que necesita este candado para
    // seguir, y es el único camino a su estado mientras tanto.
    let p = unsafe { t.propio() };
    f(&mut d, p)
}

/// `struct user_regs_struct`.
type Usuario = [u64; 27];

fn a_usuario(p: &EstadoPropio) -> Usuario {
    let r = &p.huesped.registros;
    [
        r.r15, r.r14, r.r13, r.r12, r.rbp, r.rbx, r.r11, r.r10, r.r9, r.r8, r.rax, r.rcx, r.rdx, r.rsi, r.rdi, p.llamada as u64,
        r.rip, CS, r.rflags, r.rsp, SS, r.fs_base, r.gs_base, 0, 0, 0, 0,
    ]
}

fn de_usuario(p: &mut EstadoPropio, v: &Usuario) -> Res<()> {
    let [r15, r14, r13, r12, rbp, rbx, r11, r10, r9, r8, rax, rcx, rdx, rsi, rdi, llamada, rip, cs, rflags, rsp, ss, fs, gs, ..] = *v;
    if cs | 3 != CS || ss | 3 != SS || [rip, rsp, fs, gs].iter().any(|d| *d >= FIN_CANONICO) {
        return Err(Errno::EIO);
    }
    let r = &mut p.huesped.registros;
    (r.r15, r.r14, r.r13, r.r12, r.rbp, r.rbx) = (r15, r14, r13, r12, rbp, rbx);
    (r.r11, r.r10, r.r9, r.r8, r.rax, r.rcx) = (r11, r10, r9, r8, rax, rcx);
    (r.rdx, r.rsi, r.rdi, r.rip, r.rsp) = (rdx, rsi, rdi, rip, rsp);
    (r.fs_base, r.gs_base) = (fs, gs);
    r.rflags = r.rflags & !BANDERAS_PROPIAS | rflags & BANDERAS_PROPIAS;
    p.llamada = llamada as i64;
    Ok(())
}

fn bytes_de_palabras(v: &[u64]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// `u_debugreg` en `struct user`, y su tamaño.
const DEPURACION_EN_USUARIO: u64 = 848;
const TAMANO_DE_USUARIO: u64 = 912;

fn leer_de_usuario(t: &Hilo, donde: u64) -> Res<u64> {
    if donde % 8 != 0 || donde >= TAMANO_DE_USUARIO {
        return Err(Errno::EIO);
    }
    con_parado(t, |_, p| {
        let dr = &p.huesped.depuracion;
        Ok(match donde {
            d if d < 216 => a_usuario(p)[(d / 8) as usize],
            d if d >= DEPURACION_EN_USUARIO => [dr.dr0, dr.dr1, dr.dr2, dr.dr3, 0, 0, dr.dr6, dr.dr7][((d - 848) / 8) as usize],
            _ => 0,
        })
    })
}

fn escribir_de_usuario(t: &Hilo, donde: u64, valor: u64) -> Res<()> {
    if donde % 8 != 0 || donde >= TAMANO_DE_USUARIO {
        return Err(Errno::EIO);
    }
    con_parado(t, |_, p| {
        if donde < 216 {
            let mut v = a_usuario(p);
            v[(donde / 8) as usize] = valor;
            return de_usuario(p, &v);
        }
        if donde < DEPURACION_EN_USUARIO {
            return Err(Errno::EIO);
        }
        let mut dr = p.huesped.depuracion;
        match (donde - DEPURACION_EN_USUARIO) / 8 {
            0 => dr.dr0 = valor,
            1 => dr.dr1 = valor,
            2 => dr.dr2 = valor,
            3 => dr.dr3 = valor,
            6 => dr.dr6 = valor,
            // Los bits de exactitud (LE, GE) y GD no llegan al procesador.
            7 => dr.dr7 = valor & 0xffff_00ff,
            _ => return Err(Errno::EIO),
        }
        validos(&dr)?;
        p.huesped.depuracion = dr;
        Ok(())
    })
}

/// Lo que el núcleo acepta al entrar al programa: cada punto activo con su
/// dirección de usuario, alineada a su largo, y sin puertos de entrada y salida.
fn validos(dr: &RegistrosDepuracion) -> Res<()> {
    for (i, direccion) in [dr.dr0, dr.dr1, dr.dr2, dr.dr3].into_iter().enumerate() {
        if direccion >= FIN_CANONICO {
            return Err(Errno::EINVAL);
        }
        if dr.dr7 >> (2 * i) & 3 == 0 {
            continue;
        }
        let tipo = dr.dr7 >> (16 + 4 * i) & 3;
        let largo = dr.dr7 >> (18 + 4 * i) & 3;
        let bytes = [1, 2, 8, 4][largo as usize];
        if tipo == 2 || tipo == 0 && largo != 0 || direccion % bytes != 0 {
            return Err(Errno::EINVAL);
        }
    }
    Ok(())
}

/// `GETREGSET` y `SETREGSET`: el conjunto `tipo` y el `iovec` de `dir`.
fn conjunto_de_registros(t: &Hilo, tipo: u64, iovec: u64, escribir: bool) -> Res {
    let [base, largo] = usuario::leer::<[u64; 2]>(iovec)?;
    let xcr0 = Vectorial::xcr0();
    let (tamano, unidad) = match tipo {
        1 => (216, 8),                                                    // NT_PRSTATUS
        2 => (512, 4),                                                    // NT_PRFPREG
        0x202 if xcr0 != 0 => (con_parado(t, |d, _| Ok(d.vectorial.as_ref().map_or(0, |v| v.bytes().len())))?, 8), // NT_X86_XSTATE
        _ => return Err(Errno::EINVAL),
    };
    if largo % unidad != 0 {
        return Err(Errno::EINVAL);
    }
    let n = usize::try_from(largo).unwrap_or(usize::MAX).min(tamano);
    let mut actual = con_parado(t, |d, p| {
        Ok(match (tipo, d.vectorial.as_ref()) {
            (1, _) => bytes_de_palabras(&a_usuario(p)),
            (_, Some(v)) => v.bytes()[..tamano].to_vec(),
            _ => return Err(Errno::ESRCH),
        })
    })?;
    if escribir {
        // El área XSAVE se cambia entera o nada.
        if tipo == 0x202 && n != tamano {
            return Err(Errno::EFAULT);
        }
        usuario::leer_bytes(base, &mut actual[..n])?;
        con_parado(t, |d, p| {
            if tipo == 1 {
                let mut v = [0u64; 27];
                for (x, b) in v.iter_mut().zip(actual.chunks_exact(8)) {
                    let mut c = [0; 8];
                    c.copy_from_slice(b);
                    *x = u64::from_le_bytes(c);
                }
                return de_usuario(p, &v);
            }
            let Some(v) = d.vectorial.as_mut() else { return Err(Errno::ESRCH) };
            if tipo == 2 {
                v.bytes_mut()[..416].copy_from_slice(&actual[..416]);
                let bv = v.componentes() | 3;
                v.fijar_componentes(bv);
            } else {
                let mut c = [0; 8];
                c.copy_from_slice(&actual[512..520]);
                if u64::from_le_bytes(c) & !xcr0 != 0 || actual[520..576].iter().any(|x| *x != 0) {
                    return Err(Errno::EINVAL);
                }
                v.bytes_mut().copy_from_slice(&actual);
            }
            d.vectorial_cambiado = true;
            Ok(())
        })?;
    } else {
        if tipo == 0x202 {
            // Donde gdb lee XCR0.
            actual[464..472].copy_from_slice(&xcr0.to_le_bytes());
        }
        usuario::escribir_bytes(base, &actual[..n])?;
    }
    usuario::escribir(iovec + 8, &(n as u64))?;
    Ok(0)
}

/// `struct ptrace_syscall_info`.
fn informacion_de_llamada(t: &Hilo, cabe: u64, dir: u64) -> Res {
    let (v, hay) = con_parado(t, |d, p| {
        let r = &p.huesped.registros;
        let mut v = [0u64; 11];
        v[1] = r.rip;
        v[2] = r.rsp;
        let clase = d.parada.as_ref().map(|x| x.clase);
        let (op, hay) = match clase {
            Some(Clase::Entrada) => (1, 80),
            Some(Clase::Salida) => (2, 33),
            Some(Clase::Suceso(suceso::SECCOMP)) => (3, 84),
            _ => (0, 24),
        };
        // AUDIT_ARCH_X86_64.
        v[0] = op | 0xC000_003E << 32;
        if op == 1 || op == 3 {
            v[3..10].copy_from_slice(&[p.llamada as u64, r.rdi, r.rsi, r.rdx, r.r10, r.r8, r.r9]);
            v[10] = d.mensaje & 0xffff;
        } else if op == 2 {
            v[3] = r.rax;
            v[4] = u64::from((-4095..0).contains(&(r.rax as i64)));
        }
        Ok((v, hay))
    })?;
    let bytes = bytes_de_palabras(&v);
    let n = usize::try_from(cabe).unwrap_or(usize::MAX).min(hay);
    usuario::escribir_bytes(dir, &bytes[..n])?;
    Ok(hay as i64)
}

fn mirar_pendientes(t: &Hilo, args: u64, salida: u64) -> Res {
    let [desde, resto] = usuario::leer::<[u64; 2]>(args)?;
    let (banderas, cuantas) = (resto as u32, (resto >> 32) as i32);
    if banderas & !1 != 0 || cuantas < 0 {
        return Err(Errno::EINVAL);
    }
    let desde = usize::try_from(desde).map_err(|_| Errno::EINVAL)?;
    let elegir = |cola: &alloc::collections::VecDeque<Info>| {
        cola.iter().skip(desde).take(cuantas as usize).copied().collect::<Vec<_>>()
    };
    // PTRACE_PEEKSIGINFO_SHARED.
    let lista = if banderas & 1 != 0 {
        elegir(&t.proceso.pendientes.tomar().cola)
    } else {
        elegir(&t.senales.tomar().pendientes.cola)
    };
    for (i, info) in lista.iter().enumerate() {
        usuario::escribir(salida.wrapping_add(128 * i as u64), &info.a_siginfo())?;
    }
    Ok(lista.len() as i64)
}

/// `CONT`, `SYSCALL`, `SINGLESTEP`, `SYSEMU*` y `DETACH`.
fn reanudar(t: &Hilo, pedido: u64, senal: u64) -> Res {
    if senal > num::MAXIMA as u64 {
        return Err(Errno::EIO);
    }
    let senal = senal as i32;
    con_parado(t, |d, p| {
        let modo = match pedido {
            pedir::SYSCALL => Modo::Llamada,
            pedir::SINGLESTEP => Modo::Paso,
            pedir::SYSEMU => Modo::Sysemu,
            pedir::SYSEMU_SINGLESTEP => Modo::SysemuPaso,
            _ => Modo::Correr,
        };
        let r = &mut p.huesped.registros;
        if matches!(modo, Modo::Paso | Modo::SysemuPaso) {
            d.paso_puesto = d.paso_puesto || r.rflags & TF == 0;
            r.rflags |= TF;
        } else if d.paso_puesto {
            d.paso_puesto = false;
            r.rflags &= !TF;
        }
        // Parado dentro de una llamada: su salida también se informa.
        if modo == Modo::Llamada && matches!(d.parada.as_ref().map(|x| x.clase), Some(Clase::Suceso(_))) && p.llamada >= 0 {
            d.en_llamada = true;
        }
        if pedido == pedir::DETACH {
            soltar(d, senal);
        } else {
            d.modo = modo;
            d.orden = Some(senal);
        }
        Ok(())
    })?;
    t.mirar.store(true, Ordering::SeqCst);
    t.timbre.tocar();
    Ok(0)
}

fn sobre_seguido(h: &Hilo, t: &Hilo, pedido: u64, dir: u64, dato: u64) -> Res {
    match pedido {
        pedir::KILL => {
            a_proceso(&t.proceso, Info::de_proceso(num::KILL, codigo::USUARIO, h.proceso.pid, h.credenciales().uid))?;
            Ok(0)
        }
        pedir::INTERRUPT => {
            {
                let mut d = t.depuracion.tomar();
                if !d.con_seize {
                    return Err(Errno::EIO);
                }
                d.interrumpir = true;
            }
            t.despertar();
            Ok(0)
        }
        pedir::LISTEN => {
            con_parado(t, |d, _| {
                let grupo = matches!(d.parada.as_ref().map(|x| x.clase), Some(Clase::Grupo | Clase::Suceso(suceso::STOP)));
                if !d.con_seize || !grupo {
                    return Err(Errno::EIO);
                }
                d.escuchando = true;
                if let Some(p) = d.parada.as_mut() {
                    p.visto = true;
                }
                Ok(())
            })?;
            t.timbre.tocar();
            Ok(0)
        }
        pedir::CONT | pedir::SYSCALL | pedir::SINGLESTEP | pedir::SYSEMU | pedir::SYSEMU_SINGLESTEP | pedir::DETACH => {
            reanudar(t, pedido, dato)
        }
        // El resto pide que esté parado.
        _ => {
            con_parado(t, |_, _| Ok(()))?;
            parado(t, pedido, dir, dato)
        }
    }
}

fn parado(t: &Hilo, pedido: u64, dir: u64, dato: u64) -> Res {
    match pedido {
        pedir::PEEKTEXT | pedir::PEEKDATA => {
            let mut b = [0; 8];
            if t.memoria().leer_ajena(dir, &mut b) != 8 {
                return Err(Errno::EIO);
            }
            usuario::escribir(dato, &u64::from_le_bytes(b))?;
        }
        pedir::POKETEXT | pedir::POKEDATA => {
            if t.memoria().escribir_ajena(dir, &dato.to_le_bytes(), true) != 8 {
                return Err(Errno::EIO);
            }
        }
        pedir::PEEKUSER => usuario::escribir(dato, &leer_de_usuario(t, dir)?)?,
        pedir::POKEUSER => escribir_de_usuario(t, dir, dato)?,
        pedir::GETREGS => {
            let v = con_parado(t, |_, p| Ok(a_usuario(p)))?;
            usuario::escribir(dato, &v)?;
        }
        pedir::SETREGS => {
            let v: Usuario = usuario::leer(dato)?;
            con_parado(t, |_, p| de_usuario(p, &v))?;
        }
        pedir::GETFPREGS => {
            let v = con_parado(t, |d, _| d.vectorial.as_ref().map(|v| v.bytes()[..512].to_vec()).ok_or(Errno::ESRCH))?;
            usuario::escribir_bytes(dato, &v)?;
        }
        pedir::SETFPREGS => {
            let mut nuevo = [0u8; 512];
            usuario::leer_bytes(dato, &mut nuevo)?;
            con_parado(t, |d, _| {
                let v = d.vectorial.as_mut().ok_or(Errno::ESRCH)?;
                v.bytes_mut()[..416].copy_from_slice(&nuevo[..416]);
                let bv = v.componentes() | 3;
                v.fijar_componentes(bv);
                d.vectorial_cambiado = true;
                Ok(())
            })?;
        }
        pedir::GETREGSET => return conjunto_de_registros(t, dir, dato, false),
        pedir::SETREGSET => return conjunto_de_registros(t, dir, dato, true),
        pedir::GETSIGINFO => {
            let i = con_parado(t, |d, _| {
                // La parada de grupo de un `ATTACH` no tiene señal que contar.
                if !d.con_seize && d.parada.as_ref().is_some_and(|x| x.clase == Clase::Grupo) {
                    return Err(Errno::EINVAL);
                }
                Ok(d.info.a_siginfo())
            })?;
            usuario::escribir(dato, &i)?;
        }
        pedir::SETSIGINFO => {
            let i = Info::de_siginfo(&usuario::leer::<[u64; 16]>(dato)?);
            con_parado(t, |d, _| {
                d.info = i;
                Ok(())
            })?;
        }
        pedir::GETSIGMASK | pedir::SETSIGMASK => {
            if dir != 8 {
                return Err(Errno::EINVAL);
            }
            if pedido == pedir::GETSIGMASK {
                let m = t.senales.tomar().mascara.0;
                usuario::escribir(dato, &m)?;
            } else {
                let m = Conjunto(usuario::leer::<u64>(dato)?);
                poner_mascara(t, m);
            }
        }
        pedir::SETOPTIONS => {
            if dato & !(opcion::TODAS as u64) != 0 {
                return Err(Errno::EINVAL);
            }
            t.depuracion.tomar().opciones = dato as u32;
        }
        pedir::GETEVENTMSG => {
            let m = t.depuracion.tomar().mensaje;
            usuario::escribir(dato, &m)?;
        }
        pedir::PEEKSIGINFO => return mirar_pendientes(t, dir, dato),
        pedir::GET_SYSCALL_INFO => return informacion_de_llamada(t, dir, dato),
        pedir::GET_RSEQ_CONFIGURATION => {
            let (puntero, largo, firma) = (*t.rseq.tomar()).unwrap_or_default();
            let bytes = bytes_de_palabras(&[puntero, largo as u64 | (firma as u64) << 32, 0]);
            let n = usize::try_from(dir).unwrap_or(usize::MAX).min(bytes.len());
            usuario::escribir_bytes(dato, &bytes[..n])?;
            return Ok(bytes.len() as i64);
        }
        pedir::ARCH_PRCTL => {
            // ARCH_SET_GS, SET_FS, GET_FS y GET_GS; `dato` es cuál.
            match dato {
                0x1001 | 0x1002 => {
                    if dir >= FIN_CANONICO {
                        return Err(Errno::EPERM);
                    }
                    con_parado(t, |_, p| {
                        let r = &mut p.huesped.registros;
                        if dato == 0x1001 { r.gs_base = dir } else { r.fs_base = dir }
                        Ok(())
                    })?;
                }
                0x1003 | 0x1004 => {
                    let v = con_parado(t, |_, p| {
                        let r = &p.huesped.registros;
                        Ok(if dato == 0x1003 { r.fs_base } else { r.gs_base })
                    })?;
                    usuario::escribir(dir, &v)?;
                }
                _ => return Err(Errno::EINVAL),
            }
        }
        _ => return Err(Errno::EIO),
    }
    Ok(0)
}
