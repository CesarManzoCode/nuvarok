//! Esperar dentro de la personalidad: colas de lo que puede despertar a
//! alguien (un archivo, una tubería, un hijo que termina) y la espera de un
//! hilo de Linux, que una señal corta.
//!
//! Regla de candados: ninguna función de aquí se llama con el candado de lo
//! que se espera tomado dentro de `condicion` por otro camino; `despertar` se
//! puede llamar con cualquier candado de un objeto tomado (solo toma el de la
//! cola y despierta).

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca as nv;
use nv::sinc::Mutex;
use nv::tiempo::Instante;

use crate::errno::{Errno, Res};
use crate::hilo::Hilo;

/// Bits de `poll` (y de `epoll`, que usa los mismos).
pub mod ev {
    pub const ENTRADA: u32 = 0x001;
    pub const URGENTE: u32 = 0x002;
    pub const SALIDA: u32 = 0x004;
    pub const ERROR: u32 = 0x008;
    pub const COLGADO: u32 = 0x010;
    pub const INVALIDO: u32 = 0x020;
    pub const ENTRADA_NORMAL: u32 = 0x040;
    pub const ENTRADA_BANDA: u32 = 0x080;
    pub const SALIDA_NORMAL: u32 = 0x100;
    pub const SALIDA_BANDA: u32 = 0x200;
    pub const PAR_COLGADO: u32 = 0x2000;
    pub const LECTURA: u32 = ENTRADA | ENTRADA_NORMAL;
    pub const ESCRITURA: u32 = SALIDA | SALIDA_NORMAL;
    pub const TODOS: u32 = u32::MAX;
}

/// Quien quiere saber que algo cambió. Se le llama con candados ajenos
/// tomados: no duerme ni consulta el objeto que avisa.
pub trait Avisable: Send + Sync {
    fn avisar(&self, eventos: u32);
}

struct Inscrito {
    id: u64,
    eventos: u32,
    quien: Weak<dyn Avisable>,
}

/// Cola de interesados en un objeto.
pub struct Cola {
    inscritos: Mutex<Vec<Inscrito>>,
}

/// Interés registrado en una cola: al soltarlo se quita.
pub struct Inscripcion<'a> {
    cola: &'a Cola,
    id: u64,
}

static SIGUIENTE: AtomicU64 = AtomicU64::new(1);

impl Cola {
    pub const fn nueva() -> Cola {
        Cola { inscritos: Mutex::new(Vec::new()) }
    }

    /// Anota a `quien`; se le avisa cuando pase algo de `eventos` (`ERROR` y
    /// `COLGADO` siempre). Devuelve el número con que se quita.
    pub fn anotar(&self, eventos: u32, quien: Weak<dyn Avisable>) -> u64 {
        let id = SIGUIENTE.fetch_add(1, Ordering::Relaxed);
        self.inscritos.tomar().push(Inscrito { id, eventos: eventos | ev::ERROR | ev::COLGADO, quien });
        id
    }

    pub fn quitar(&self, id: u64) {
        self.inscritos.tomar().retain(|i| i.id != id);
    }

    pub fn inscribir(&self, eventos: u32, quien: Weak<dyn Avisable>) -> Inscripcion<'_> {
        Inscripcion { cola: self, id: self.anotar(eventos, quien) }
    }

    /// Avisa a todos los interesados en `eventos`.
    pub fn despertar(&self, eventos: u32) {
        let mut muertos = false;
        let mut avisar: Vec<Arc<dyn Avisable>> = Vec::new();
        {
            let inscritos = self.inscritos.tomar();
            for i in inscritos.iter().filter(|i| i.eventos & eventos != 0) {
                match i.quien.upgrade() {
                    Some(q) => avisar.push(q),
                    None => muertos = true,
                }
            }
        }
        for q in &avisar {
            q.avisar(eventos);
        }
        if muertos {
            self.inscritos.tomar().retain(|i| i.quien.strong_count() != 0);
        }
    }
}

impl Drop for Inscripcion<'_> {
    fn drop(&mut self) {
        self.cola.quitar(self.id);
    }
}

/// Espera hasta que `condicion` dé un valor. La vuelve a probar cada vez que
/// despierta alguna de `colas`. `plazo` vencido → `ETIMEDOUT`; una señal que
/// hay que atender → `REINICIAR`; quien llama cambia esos errores por los que
/// su llamada promete.
pub fn esperar<T>(
    h: &Hilo,
    colas: &[(&Cola, u32)],
    plazo: Option<Instante>,
    condicion: impl FnMut() -> Option<Res<T>>,
) -> Res<T> {
    esperar_con(h, colas, plazo, true, condicion)
}

/// Como `esperar`; con `interrumpible` en falso solo la corta que el hilo
/// tenga que morir.
pub fn esperar_con<T>(
    h: &Hilo,
    colas: &[(&Cola, u32)],
    plazo: Option<Instante>,
    interrumpible: bool,
    mut condicion: impl FnMut() -> Option<Res<T>>,
) -> Res<T> {
    if let Some(r) = condicion() {
        return r;
    }
    dormir_hasta(h, colas, plazo, interrumpible, condicion)
}

/// Como `esperar`, para quien ya probó `condicion` y no dio nada.
pub fn esperar_mirado<T>(
    h: &Hilo,
    colas: &[(&Cola, u32)],
    plazo: Option<Instante>,
    condicion: impl FnMut() -> Option<Res<T>>,
) -> Res<T> {
    dormir_hasta(h, colas, plazo, true, condicion)
}

fn dormir_hasta<T>(
    h: &Hilo,
    colas: &[(&Cola, u32)],
    plazo: Option<Instante>,
    interrumpible: bool,
    mut condicion: impl FnMut() -> Option<Res<T>>,
) -> Res<T> {
    let timbre: Weak<dyn Avisable> = h.timbre_debil();
    let _inscripciones: Vec<Inscripcion<'_>> = colas.iter().map(|(c, e)| c.inscribir(*e, timbre.clone())).collect();
    loop {
        // Se limpia antes de mirar: lo que pase después lo vuelve a tocar.
        h.timbre.limpiar();
        if let Some(r) = condicion() {
            return r;
        }
        if h.debe_morir() || interrumpible && h.senal_por_atender() {
            return Err(Errno::REINICIAR);
        }
        if plazo.is_some_and(|p| p.vencido()) {
            return Err(Errno::ETIMEDOUT);
        }
        h.timbre.dormir(plazo);
    }
}
