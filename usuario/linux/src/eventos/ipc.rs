//! Lo común de la comunicación entre procesos de System V: identificadores,
//! claves, permisos y el espacio de cada distribución (`Mundo`).

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicI32, Ordering};

use biblioteca as nv;
use nv::sinc::Mutex;

use super::memoria_compartida::Segmento;
use super::mensajes::Buzon;
use super::semaforos::Grupo;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::mundo::Mundo;
use crate::procesos::espacios::{self, Dueno};

pub const CREAR: u32 = 0o1000;
pub const EXCLUSIVO: u32 = 0o2000;
pub const SIN_ESPERAR: u32 = 0o4000;
const PRIVADA: i32 = 0;
pub const QUITAR: i32 = 0;
pub const FIJAR: i32 = 1;
pub const LEER_ESTADO: i32 = 2;
pub const DATOS: i32 = 3;
const CAP_IPC_OWNER: u32 = 15;
const CAP_SYS_ADMIN: u32 = 21;
/// Objetos de cada clase por distribución.
const MAXIMOS: usize = 4096;

/// Dueño y permisos (`ipc_perm`).
#[derive(Clone, Copy, Debug)]
pub struct Permisos {
    pub clave: i32,
    pub uid: u32,
    pub gid: u32,
    pub cuid: u32,
    pub cgid: u32,
    pub modo: u32,
}

pub const LEER: u32 = 4;
pub const ESCRIBIR: u32 = 2;

impl Permisos {
    pub fn nuevos(h: &Hilo, clave: i32, banderas: u32) -> Permisos {
        let c = h.credenciales();
        Permisos { clave, uid: c.euid, gid: c.egid, cuid: c.euid, cgid: c.egid, modo: banderas & 0o777 }
    }

    pub fn comprobar(&self, h: &Hilo, quiere: u32) -> Res<()> {
        let c = h.credenciales();
        let bits = if c.euid == self.uid || c.euid == self.cuid {
            self.modo >> 6
        } else if c.es_del_grupo(self.gid) || c.es_del_grupo(self.cgid) {
            self.modo >> 3
        } else {
            self.modo
        };
        let puede = quiere & !bits & 7 == 0 || espacios::puede_sobre(&c, de_hilo(h).dueno.as_ref(), CAP_IPC_OWNER);
        if puede { Ok(()) } else { Err(Errno::EACCES) }
    }

    /// Para cambiarlo o borrarlo.
    pub fn duenio(&self, h: &Hilo) -> Res<()> {
        let c = h.credenciales();
        let suyo = c.euid == self.uid || c.euid == self.cuid;
        let puede = suyo || espacios::puede_sobre(&c, de_hilo(h).dueno.as_ref(), CAP_SYS_ADMIN);
        if puede { Ok(()) } else { Err(Errno::EPERM) }
    }

    /// `ipc64_perm` (48 bytes).
    pub fn crudo(&self, h: &Hilo, id: i32) -> [u64; 6] {
        let (uid, gid) = (|n| espacios::uid_visto(h, n), |n| espacios::gid_visto(h, n));
        let par = |a: u32, b: u32| u64::from(a) | u64::from(b) << 32;
        [
            par(self.clave as u32, uid(self.uid)),
            par(gid(self.gid), uid(self.cuid)),
            par(gid(self.cgid), self.modo),
            u64::from(id as u32 & 0xffff),
            0,
            0,
        ]
    }

    /// `IPC_SET`: toma dueño, grupo y permisos de un `ipc64_perm`.
    pub fn fijar(&mut self, h: &Hilo, crudo: &[u64]) -> Res<()> {
        let uid = espacios::uid_global(h, (crudo[0] >> 32) as u32)?;
        let gid = espacios::gid_global(h, crudo[1] as u32)?;
        (self.uid, self.gid) = (uid, gid);
        self.modo = self.modo & !0o777 | (crudo[2] >> 32) as u32 & 0o777;
        Ok(())
    }
}

/// Lo que se guarda en una tabla de System V.
pub trait Objeto {
    fn permisos(&self) -> Permisos;
}

/// Objetos de una clase, por identificador.
pub struct Tabla<T> {
    pub todos: Mutex<BTreeMap<i32, Arc<T>>>,
    siguiente: AtomicI32,
}

impl<T: Objeto> Tabla<T> {
    const fn nueva() -> Tabla<T> {
        Tabla { todos: Mutex::new(BTreeMap::new()), siguiente: AtomicI32::new(0) }
    }

    /// `shmget`, `semget` y `msgget`: el de la clave, o uno nuevo con `crear`.
    pub fn obtener(
        &self,
        h: &Hilo,
        clave: i32,
        banderas: u32,
        sirve: impl Fn(&T) -> Res<()>,
        crear: impl FnOnce(Permisos) -> Res<T>,
    ) -> Res {
        let mut todos = self.todos.tomar();
        if clave != PRIVADA {
            let hay = todos.iter().find(|(_, o)| o.permisos().clave == clave).map(|(id, o)| (*id, o.clone()));
            if let Some((id, o)) = hay {
                if banderas & (CREAR | EXCLUSIVO) == CREAR | EXCLUSIVO {
                    return Err(Errno::EEXIST);
                }
                let pedido = (banderas >> 6 | banderas >> 3 | banderas) & 7;
                o.permisos().comprobar(h, pedido)?;
                sirve(&o)?;
                return Ok(i64::from(id));
            }
            if banderas & CREAR == 0 {
                return Err(Errno::ENOENT);
            }
        }
        if todos.len() >= MAXIMOS {
            return Err(Errno::ENOSPC);
        }
        let objeto = crear(Permisos::nuevos(h, clave, banderas))?;
        let id = self.siguiente.fetch_add(1, Ordering::Relaxed) & i32::MAX;
        todos.insert(id, Arc::new(objeto));
        Ok(i64::from(id))
    }

    pub fn buscar(&self, id: i32) -> Res<Arc<T>> {
        self.todos.tomar().get(&id).cloned().ok_or(Errno::EINVAL)
    }

    /// El que ocupa el lugar `indice` (`SHM_STAT` y compañía).
    pub fn por_indice(&self, indice: i32) -> Res<(i32, Arc<T>)> {
        let todos = self.todos.tomar();
        let n = usize::try_from(indice).map_err(|_| Errno::EINVAL)?;
        todos.iter().nth(n).map(|(id, o)| (*id, o.clone())).ok_or(Errno::EINVAL)
    }

    /// El índice más alto en uso.
    pub fn ultimo(&self) -> i64 {
        self.todos.tomar().len().saturating_sub(1) as i64
    }
}

pub struct Espacio {
    /// El de `/proc/<pid>/ns/ipc`; 0 = el de una distribución.
    pub numero: u64,
    pub dueno: Dueno,
    pub memorias: Tabla<Segmento>,
    pub semaforos: Tabla<Grupo>,
    pub mensajes: Tabla<Buzon>,
}

/// Los que abrió `CLONE_NEWIPC`.
static AISLADOS: Mutex<Vec<Weak<Espacio>>> = Mutex::new(Vec::new());

impl Espacio {
    fn nuevo(numero: u64, dueno: Dueno) -> Arc<Espacio> {
        Arc::new(Espacio { numero, dueno, memorias: Tabla::nueva(), semaforos: Tabla::nueva(), mensajes: Tabla::nueva() })
    }

    pub fn aislado(numero: u64, dueno: Dueno) -> Arc<Espacio> {
        let e = Espacio::nuevo(numero, dueno);
        let mut v = AISLADOS.tomar();
        v.retain(|x| x.strong_count() != 0);
        v.push(Arc::downgrade(&e));
        e
    }
}

impl Drop for Espacio {
    fn drop(&mut self) {
        if self.numero != 0 {
            super::colas_posix::olvidar(self.numero);
        }
    }
}

/// El de `h`: el suyo aparte o el de su distribución.
pub fn de_hilo(h: &Hilo) -> Arc<Espacio> {
    let suyo = h.datos.espacios.tomar().ipc.clone();
    suyo.unwrap_or_else(|| de(&h.proceso.mundo))
}

/// Todos donde un proceso de `mundo` pudo dejar algo.
pub fn donde_estuvo(mundo: &Arc<Mundo>) -> Vec<Arc<Espacio>> {
    let mut v: Vec<Arc<Espacio>> = AISLADOS.tomar().iter().filter_map(Weak::upgrade).collect();
    v.push(de(mundo));
    v
}

static ESPACIOS: Mutex<BTreeMap<usize, Arc<Espacio>>> = Mutex::new(BTreeMap::new());

/// El espacio de IPC de una distribución.
pub fn de(mundo: &Arc<Mundo>) -> Arc<Espacio> {
    ESPACIOS
        .tomar()
        .entry(Arc::as_ptr(mundo) as usize)
        .or_insert_with(|| Espacio::nuevo(0, None))
        .clone()
}

/// Segundos desde 1970, como los guardan estos objetos.
pub fn ahora() -> u64 {
    (nv::tiempo::pared() / 1_000_000_000) as u64
}

/// Texto de `/proc/sysvipc/<nombre>` (`shm`, `sem`, `msg`).
pub fn proc_sysvipc(h: &Hilo, nombre: &str) -> Option<String> {
    let e = de_hilo(h);
    let mut t = String::new();
    match nombre {
        "shm" => {
            t.push_str("       key      shmid perms                  size  cpid  lpid nattch   uid   gid  cuid  cgid      atime      dtime      ctime                   rss                  swap\n");
            for (id, s) in e.memorias.todos.tomar().iter() {
                s.linea(*id, &mut t);
            }
        }
        "sem" => {
            t.push_str("       key      semid perms      nsems   uid   gid  cuid  cgid      otime      ctime\n");
            for (id, g) in e.semaforos.todos.tomar().iter() {
                g.linea(*id, &mut t);
            }
        }
        "msg" => {
            t.push_str("       key      msqid perms      cbytes       qnum lspid lrpid   uid   gid  cuid  cgid      stime      rtime      ctime\n");
            for (id, b) in e.mensajes.todos.tomar().iter() {
                b.linea(*id, &mut t);
            }
        }
        _ => return None,
    }
    Some(t)
}
