//! Semáforos de System V (`semget`, `semop`, `semtimedop`, `semctl`).

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use biblioteca::sinc::Mutex;

use super::base;
use super::ipc::{self, Objeto, Permisos};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, ev};
use crate::hilo::Hilo;
use crate::proceso::Proceso;
use crate::usuario;

const DESHACER: u16 = 0x1000;
const MAXIMO_VALOR: i32 = 32767;
/// `SEMMSL` y `SEMOPM`.
const POR_GRUPO: usize = 32000;
const POR_LLAMADA: u64 = 500;
const PID: i32 = 11;
const VALOR: i32 = 12;
const VALORES: i32 = 13;
const ESPERAN_SUBIR: i32 = 14;
const ESPERAN_CERO: i32 = 15;
const FIJAR_VALOR: i32 = 16;
const FIJAR_VALORES: i32 = 17;
const STAT_INDICE: i32 = 18;
const INFORMACION: i32 = 19;
const STAT_CUALQUIERA: i32 = 20;

#[derive(Clone, Copy, Default)]
struct Semaforo {
    valor: u16,
    pid: i32,
    esperan_subir: u16,
    esperan_cero: u16,
}

struct Datos {
    permisos: Permisos,
    semaforos: Vec<Semaforo>,
    operado: u64,
    cambio: u64,
    /// Lo que cada proceso tiene que deshacer al morir.
    deshacer: BTreeMap<i32, BTreeMap<u16, i32>>,
    borrado: bool,
}

pub struct Grupo {
    datos: Mutex<Datos>,
    cola: Cola,
}

impl Objeto for Grupo {
    fn permisos(&self) -> Permisos {
        self.datos.tomar().permisos
    }
}

impl Grupo {
    pub fn linea(&self, id: i32, t: &mut String) {
        let d = self.datos.tomar();
        let p = d.permisos;
        let _ = writeln!(
            t,
            "{:10} {:10}  {:4o} {:10} {:5} {:5} {:5} {:5} {:10} {:10}",
            p.clave, id, p.modo, d.semaforos.len(), p.uid, p.gid, p.cuid, p.cgid, d.operado, d.cambio
        );
    }

    /// `semid64_ds` (104 bytes).
    fn crudo(&self, h: &Hilo, id: i32) -> [u64; 13] {
        let d = self.datos.tomar();
        let mut r = [0u64; 13];
        r[..6].copy_from_slice(&d.permisos.crudo(h, id));
        r[6] = d.operado;
        r[8] = d.cambio;
        r[10] = d.semaforos.len() as u64;
        r
    }
}

pub fn semget(h: &Hilo, clave: i32, cuantos: i32, banderas: u32) -> Res {
    let cuantos = usize::try_from(cuantos).ok().filter(|n| *n <= POR_GRUPO).ok_or(Errno::EINVAL)?;
    ipc::de_hilo(h).semaforos.obtener(
        h,
        clave,
        banderas,
        |g| if cuantos > g.datos.tomar().semaforos.len() { Err(Errno::EINVAL) } else { Ok(()) },
        |permisos| {
            if cuantos == 0 {
                return Err(Errno::EINVAL);
            }
            let datos = Datos {
                permisos,
                semaforos: alloc::vec![Semaforo::default(); cuantos],
                operado: 0,
                cambio: ipc::ahora(),
                deshacer: BTreeMap::new(),
                borrado: false,
            };
            Ok(Grupo { datos: Mutex::new(datos), cola: Cola::nueva() })
        },
    )
}

#[derive(Clone, Copy)]
struct Operacion {
    numero: u16,
    cuanto: i16,
    banderas: u16,
}

/// Todas o ninguna. `Err` con el índice de la que no puede todavía.
fn probar(d: &mut Datos, ops: &[Operacion], pid: i32) -> Result<Res<()>, usize> {
    let mut nuevos: BTreeMap<u16, i32> = BTreeMap::new();
    for (i, op) in ops.iter().enumerate() {
        let Some(s) = d.semaforos.get(usize::from(op.numero)) else { return Ok(Err(Errno::EFBIG)) };
        let v = nuevos.entry(op.numero).or_insert(i32::from(s.valor));
        if op.cuanto == 0 {
            if *v != 0 {
                return Err(i);
            }
        } else {
            let r = *v + i32::from(op.cuanto);
            if r < 0 {
                return Err(i);
            }
            if r > MAXIMO_VALOR {
                return Ok(Err(Errno::ERANGE));
            }
            *v = r;
        }
    }
    for op in ops {
        if op.banderas & DESHACER != 0 && op.cuanto != 0 {
            let ajuste = d.deshacer.entry(pid).or_default().entry(op.numero).or_insert(0);
            *ajuste = (*ajuste - i32::from(op.cuanto)).clamp(-MAXIMO_VALOR, MAXIMO_VALOR);
        }
    }
    for op in ops {
        if let Some(s) = d.semaforos.get_mut(usize::from(op.numero)) {
            s.pid = pid;
        }
    }
    for (n, v) in nuevos {
        if let Some(s) = d.semaforos.get_mut(usize::from(n)) {
            s.valor = v as u16;
        }
    }
    d.operado = ipc::ahora();
    Ok(Ok(()))
}

pub fn semop(h: &Hilo, id: i32, dir: u64, cuantas: u64, tiempo: u64) -> Res {
    if cuantas == 0 {
        return Err(Errno::EINVAL);
    }
    if cuantas > POR_LLAMADA {
        return Err(Errno::E2BIG);
    }
    let mut ops = Vec::new();
    for i in 0..cuantas {
        let b = usuario::leer::<[u16; 3]>(dir.checked_add(i * 6).ok_or(Errno::EFAULT)?)?;
        ops.push(Operacion { numero: b[0], cuanto: b[1] as i16, banderas: b[2] });
    }
    let plazo = if tiempo == 0 { None } else { Some(base::dentro_de(base::leer_ns(tiempo)?)) };
    let g = ipc::de_hilo(h).semaforos.buscar(id)?;
    let escribe = ops.iter().any(|o| o.cuanto != 0);
    g.permisos().comprobar(h, if escribe { ipc::ESCRIBIR } else { ipc::LEER })?;
    let pid = h.proceso.pid;
    // Dónde se anotó que se espera, para `GETNCNT` y `GETZCNT`.
    let mut esperando: Option<(u16, bool)> = None;
    let contar = |d: &mut Datos, (n, cero): (u16, bool), suma: i32| {
        if let Some(s) = d.semaforos.get_mut(usize::from(n)) {
            let c = if cero { &mut s.esperan_cero } else { &mut s.esperan_subir };
            *c = c.saturating_add_signed(suma as i16);
        }
    };
    let r = base::esperar_o_plazo(h, &[(&g.cola, ev::TODOS)], plazo, || {
        let mut d = g.datos.tomar();
        if let Some(e) = esperando.take() {
            contar(&mut d, e, -1);
        }
        if d.borrado {
            return Some(Err(Errno::EIDRM));
        }
        match probar(&mut d, &ops, pid) {
            Ok(r) => Some(r),
            Err(i) => {
                let op = ops[i];
                if u32::from(op.banderas) & ipc::SIN_ESPERAR != 0 {
                    return Some(Err(Errno::EAGAIN));
                }
                let e = (op.numero, op.cuanto == 0);
                contar(&mut d, e, 1);
                esperando = Some(e);
                None
            }
        }
    });
    if let Some(e) = esperando {
        contar(&mut g.datos.tomar(), e, -1);
    }
    match r.map_err(base::sin_repetir)? {
        Some(()) => {
            g.cola.despertar(ev::TODOS);
            Ok(0)
        }
        None => Err(Errno::EAGAIN),
    }
}

/// Aplica lo que `p` dejó con `SEM_UNDO`.
pub fn al_morir(p: &Proceso) {
    let grupos: Vec<_> = ipc::donde_estuvo(&p.mundo)
        .iter()
        .flat_map(|e| e.semaforos.todos.tomar().values().cloned().collect::<Vec<_>>())
        .collect();
    for g in grupos {
        {
            let mut d = g.datos.tomar();
            let Some(ajustes) = d.deshacer.remove(&p.pid) else { continue };
            for (n, a) in ajustes {
                if let Some(s) = d.semaforos.get_mut(usize::from(n)) {
                    s.valor = (i32::from(s.valor) + a).clamp(0, MAXIMO_VALOR) as u16;
                    s.pid = p.pid;
                }
            }
            d.operado = ipc::ahora();
        }
        g.cola.despertar(ev::TODOS);
    }
}

pub fn semctl(h: &Hilo, id: i32, numero: i32, orden: i32, argumento: u64) -> Res {
    let tabla = &ipc::de_hilo(h).semaforos;
    let orden = orden & !0x100;
    match orden {
        ipc::DATOS | INFORMACION => {
            // semmap, semmni, semmns, semmnu, semmsl, semopm, semume,
            // semusz, semvmx y semaem; con `SEM_INFO`, dos son los usados.
            let mut r = [1_024_000_000i32, 32000, 1_024_000_000, 32000, 32000, 500, 500, 20, 32767, 32767];
            if orden == INFORMACION {
                let todos = tabla.todos.tomar();
                r[7] = todos.len() as i32;
                r[9] = todos.values().map(|g| g.datos.tomar().semaforos.len() as i32).sum();
            }
            usuario::escribir(argumento, &r)?;
            return Ok(tabla.ultimo());
        }
        STAT_INDICE | STAT_CUALQUIERA => {
            let (real, g) = tabla.por_indice(id)?;
            if orden == STAT_INDICE {
                g.permisos().comprobar(h, ipc::LEER)?;
            }
            usuario::escribir(argumento, &g.crudo(h, real))?;
            return Ok(i64::from(real));
        }
        _ => {}
    }
    let g = tabla.buscar(id)?;
    let n = usize::try_from(numero).ok();
    let uno = |d: &Datos| n.and_then(|n| d.semaforos.get(n).copied()).ok_or(Errno::EINVAL);
    match orden {
        ipc::LEER_ESTADO => {
            g.permisos().comprobar(h, ipc::LEER)?;
            usuario::escribir(argumento, &g.crudo(h, id))?;
            Ok(0)
        }
        ipc::FIJAR => {
            g.permisos().duenio(h)?;
            let crudo = usuario::leer::<[u64; 6]>(argumento)?;
            let mut d = g.datos.tomar();
            d.permisos.fijar(h, &crudo)?;
            d.cambio = ipc::ahora();
            Ok(0)
        }
        ipc::QUITAR => {
            g.permisos().duenio(h)?;
            tabla.todos.tomar().remove(&id);
            g.datos.tomar().borrado = true;
            g.cola.despertar(ev::TODOS);
            Ok(0)
        }
        VALOR | PID | ESPERAN_SUBIR | ESPERAN_CERO => {
            g.permisos().comprobar(h, ipc::LEER)?;
            let s = uno(&g.datos.tomar())?;
            Ok(match orden {
                VALOR => i64::from(s.valor),
                PID => i64::from(h.visto(s.pid)),
                ESPERAN_SUBIR => i64::from(s.esperan_subir),
                _ => i64::from(s.esperan_cero),
            })
        }
        VALORES => {
            g.permisos().comprobar(h, ipc::LEER)?;
            let valores: Vec<u16> = g.datos.tomar().semaforos.iter().map(|s| s.valor).collect();
            for (i, v) in valores.iter().enumerate() {
                usuario::escribir(argumento.wrapping_add((i * 2) as u64), v)?;
            }
            Ok(0)
        }
        FIJAR_VALOR | FIJAR_VALORES => {
            g.permisos().comprobar(h, ipc::ESCRIBIR)?;
            let nuevos = if orden == FIJAR_VALOR {
                let v = u16::try_from(argumento as i32).ok().filter(|v| i32::from(*v) <= MAXIMO_VALOR);
                let n = n.filter(|n| *n < g.datos.tomar().semaforos.len()).ok_or(Errno::EINVAL)?;
                alloc::vec![(n, v.ok_or(Errno::ERANGE)?)]
            } else {
                let cuantos = g.datos.tomar().semaforos.len();
                let v = usuario::leer_lista::<u16>(argumento, cuantos)?;
                if v.iter().any(|v| i32::from(*v) > MAXIMO_VALOR) {
                    return Err(Errno::ERANGE);
                }
                v.into_iter().enumerate().collect()
            };
            {
                let mut d = g.datos.tomar();
                for (n, v) in nuevos {
                    if let Some(s) = d.semaforos.get_mut(n) {
                        s.valor = v;
                        s.pid = h.proceso.pid;
                    }
                    for a in d.deshacer.values_mut() {
                        a.remove(&(n as u16));
                    }
                }
                d.cambio = ipc::ahora();
            }
            g.cola.despertar(ev::TODOS);
            Ok(0)
        }
        _ => Err(Errno::EINVAL),
    }
}
