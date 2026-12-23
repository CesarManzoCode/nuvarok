//! Memoria compartida de System V (`shmget`, `shmat`, `shmdt`, `shmctl`).

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write;

use biblioteca::Memoria;
use biblioteca::sinc::Mutex;

use super::ipc::{self, Objeto, Permisos};
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::memoria::EspacioLinux;
use crate::usuario;

const SOLO_LEER: u32 = 0o10000;
const REDONDEAR: u32 = 0o20000;
const REEMPLAZAR: u32 = 0o40000;
const EJECUTAR: u32 = 0o100000;
const FIJAR_EN_MEMORIA: i32 = 11;
const SOLTAR_DE_MEMORIA: i32 = 12;
const STAT_INDICE: i32 = 13;
const INFORMACION: i32 = 14;
const STAT_CUALQUIERA: i32 = 15;
/// `SHM_DEST`.
const POR_BORRAR: u32 = 0o1000;
const PAGINA: u64 = 4096;
const MAXIMO: u64 = 1 << 40;

struct Datos {
    permisos: Permisos,
    enganches: u64,
    acceso: u64,
    soltado: u64,
    cambio: u64,
    creador: i32,
    ultimo: i32,
    borrado: bool,
}

pub struct Segmento {
    datos: Mutex<Datos>,
    memoria: Arc<Memoria>,
    tamano: u64,
}

impl Objeto for Segmento {
    fn permisos(&self) -> Permisos {
        self.datos.tomar().permisos
    }
}

impl Segmento {
    pub fn linea(&self, id: i32, t: &mut String) {
        let d = self.datos.tomar();
        let p = d.permisos;
        let _ = writeln!(
            t,
            "{:10} {:10}  {:4o} {:21} {:5} {:5}  {:5} {:5} {:5} {:5} {:5} {:10} {:10} {:10} {:21} {:21}",
            p.clave, id, p.modo, self.tamano, d.creador, d.ultimo, d.enganches, p.uid, p.gid, p.cuid, p.cgid,
            d.acceso, d.soltado, d.cambio, self.tamano, 0
        );
    }

    /// `shmid64_ds` (112 bytes).
    fn crudo(&self, id: i32) -> [u64; 14] {
        let d = self.datos.tomar();
        let mut r = [0u64; 14];
        r[..6].copy_from_slice(&d.permisos.crudo(id));
        r[6] = self.tamano;
        r[7] = d.acceso;
        r[8] = d.soltado;
        r[9] = d.cambio;
        r[10] = u64::from(d.creador as u32) | u64::from(d.ultimo as u32) << 32;
        r[11] = d.enganches;
        r
    }
}

struct Enganche {
    segmento: Arc<Segmento>,
    largo: u64,
    mundo: Arc<crate::mundo::Mundo>,
    id: i32,
}

/// Por `(espacio, dirección)`.
static ENGANCHES: Mutex<BTreeMap<(u64, u64), Enganche>> = Mutex::new(BTreeMap::new());

/// Uno menos: si estaba marcado y era el último, desaparece.
fn desenganchar(e: &Enganche, pid: Option<i32>) {
    let ultimo = {
        let mut d = e.segmento.datos.tomar();
        d.enganches = d.enganches.saturating_sub(1);
        d.soltado = ipc::ahora();
        if let Some(pid) = pid {
            d.ultimo = pid;
        }
        d.borrado && d.enganches == 0
    };
    if ultimo {
        ipc::de(&e.mundo).memorias.todos.tomar().remove(&e.id);
    }
}

fn quitar_si(cual: impl Fn(u64, u64, u64) -> bool, pid: Option<i32>) {
    let idos: Vec<Enganche> = {
        let mut todos = ENGANCHES.tomar();
        let claves: Vec<(u64, u64)> = todos.iter().filter(|((e, d), x)| cual(*e, *d, x.largo)).map(|(k, _)| *k).collect();
        claves.iter().filter_map(|k| todos.remove(k)).collect()
    };
    for e in &idos {
        desenganchar(e, pid);
    }
}

pub fn al_soltar_espacio(espacio: &EspacioLinux) {
    quitar_si(|e, _, _| e == espacio.id, None);
}

pub fn al_desmapear(espacio: &EspacioLinux, direccion: u64, largo: u64) {
    let fin = direccion.saturating_add(largo);
    quitar_si(|e, d, l| e == espacio.id && d >= direccion && d.saturating_add(l) <= fin, None);
}

pub fn al_copiar_espacio(padre: &EspacioLinux, hijo: &EspacioLinux) {
    let mut todos = ENGANCHES.tomar();
    let copias: Vec<(u64, Enganche)> = todos
        .range((padre.id, 0)..=(padre.id, u64::MAX))
        .map(|((_, d), e)| {
            (*d, Enganche { segmento: e.segmento.clone(), largo: e.largo, mundo: e.mundo.clone(), id: e.id })
        })
        .collect();
    for (dir, e) in copias {
        e.segmento.datos.tomar().enganches += 1;
        todos.insert((hijo.id, dir), e);
    }
}

pub fn shmget(h: &Hilo, clave: i32, tamano: u64, banderas: u32) -> Res {
    ipc::de(&h.proceso.mundo).memorias.obtener(
        h,
        clave,
        banderas,
        |s| if tamano > s.tamano { Err(Errno::EINVAL) } else { Ok(()) },
        |permisos| {
            if tamano == 0 || tamano > MAXIMO {
                return Err(Errno::EINVAL);
            }
            let memoria = Arc::new(Memoria::crear(tamano.next_multiple_of(PAGINA))?);
            let datos = Datos {
                permisos,
                enganches: 0,
                acceso: 0,
                soltado: 0,
                cambio: ipc::ahora(),
                creador: h.proceso.pid,
                ultimo: 0,
                borrado: false,
            };
            Ok(Segmento { datos: Mutex::new(datos), memoria, tamano })
        },
    )
}

pub fn shmat(h: &Hilo, id: i32, direccion: u64, banderas: u32) -> Res {
    let s = ipc::de(&h.proceso.mundo).memorias.buscar(id)?;
    let mut direccion = direccion;
    if direccion % PAGINA != 0 {
        if banderas & REDONDEAR == 0 {
            return Err(Errno::EINVAL);
        }
        direccion -= direccion % PAGINA;
    }
    let mut proteccion = 1;
    let mut quiere = ipc::LEER;
    if banderas & SOLO_LEER == 0 {
        proteccion |= 2;
        quiere |= ipc::ESCRIBIR;
    }
    if banderas & EJECUTAR != 0 {
        proteccion |= 4;
    }
    s.permisos().comprobar(h, quiere)?;
    let largo = s.tamano.next_multiple_of(PAGINA);
    let espacio = h.memoria();
    if banderas & REEMPLAZAR != 0 {
        if direccion == 0 {
            return Err(Errno::EINVAL);
        }
        espacio.desmapear(direccion, largo)?;
        al_desmapear(&espacio, direccion, largo);
    }
    let nombre = alloc::format!("/SYSV{:08x} (deleted)", s.permisos().clave);
    let en = espacio.mapear_memoria(direccion, &s.memoria, largo, proteccion, &nombre)?;
    {
        let mut d = s.datos.tomar();
        d.enganches += 1;
        d.acceso = ipc::ahora();
        d.ultimo = h.proceso.pid;
    }
    let e = Enganche { segmento: s, largo, mundo: h.proceso.mundo.clone(), id };
    ENGANCHES.tomar().insert((espacio.id, en), e);
    // Una dirección del programa cabe de sobra.
    Ok(en as i64)
}

pub fn shmdt(h: &Hilo, direccion: u64) -> Res {
    let espacio = h.memoria();
    let e = ENGANCHES.tomar().remove(&(espacio.id, direccion)).ok_or(Errno::EINVAL)?;
    let r = espacio.desmapear(direccion, e.largo);
    desenganchar(&e, Some(h.proceso.pid));
    r.map(|()| 0)
}

pub fn shmctl(h: &Hilo, id: i32, orden: i32, dir: u64) -> Res {
    let tabla = &ipc::de(&h.proceso.mundo).memorias;
    match orden & !0x100 {
        ipc::LEER_ESTADO => {
            let s = tabla.buscar(id)?;
            s.permisos().comprobar(h, ipc::LEER)?;
            usuario::escribir(dir, &s.crudo(id))?;
            Ok(0)
        }
        STAT_INDICE | STAT_CUALQUIERA => {
            let (real, s) = tabla.por_indice(id)?;
            if orden & !0x100 == STAT_INDICE {
                s.permisos().comprobar(h, ipc::LEER)?;
            }
            usuario::escribir(dir, &s.crudo(real))?;
            Ok(i64::from(real))
        }
        ipc::DATOS => {
            // shmmax, shmmin, shmmni, shmseg, shmall y reserva.
            usuario::escribir(dir, &[MAXIMO, 1, 4096, 4096, MAXIMO / PAGINA, 0, 0, 0, 0u64])?;
            Ok(tabla.ultimo())
        }
        INFORMACION => {
            let todos = tabla.todos.tomar();
            let paginas: u64 = todos.values().map(|s| s.tamano.div_ceil(PAGINA)).sum();
            usuario::escribir(dir, &[todos.len() as u64, paginas, paginas, 0, 0, 0u64])?;
            Ok(todos.len().saturating_sub(1) as i64)
        }
        ipc::FIJAR => {
            let s = tabla.buscar(id)?;
            s.permisos().duenio(h)?;
            let crudo = usuario::leer::<[u64; 6]>(dir)?;
            let mut d = s.datos.tomar();
            d.permisos.fijar(&crudo);
            d.cambio = ipc::ahora();
            Ok(0)
        }
        ipc::QUITAR => {
            let s = tabla.buscar(id)?;
            s.permisos().duenio(h)?;
            let ya = {
                let mut d = s.datos.tomar();
                d.borrado = true;
                // Marcado, ya no se encuentra por su clave.
                d.permisos.clave = 0;
                d.permisos.modo |= POR_BORRAR;
                d.enganches == 0
            };
            if ya {
                tabla.todos.tomar().remove(&id);
            }
            Ok(0)
        }
        // No hay intercambio a disco del que sacarla: ya está fija.
        FIJAR_EN_MEMORIA | SOLTAR_DE_MEMORIA => {
            tabla.buscar(id)?.permisos().duenio(h)?;
            Ok(0)
        }
        _ => Err(Errno::EINVAL),
    }
}
