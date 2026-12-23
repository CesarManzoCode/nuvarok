//! Lo que avisan los objetos del núcleo (canales de los servicios,
//! temporizadores) hacia las colas de la personalidad. Un solo hilo espera en
//! un puerto y llama a quien observa; así un archivo respaldado por un canal
//! se espera igual que cualquier otro.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca as nv;
use nv::interfaz::{PLAZO_INFINITO, modo_espera};
use nv::sinc::{Mutex, Una};
use nv::{Error, Manija, Puerto};

/// Quien observa un objeto. Se le llama en el hilo del reactor: hace poco y no
/// duerme esperando a un programa.
pub trait Observador: Send + Sync {
    /// `senales` observadas (`interfaz::senales`).
    fn paso(&self, senales: u32);
}

struct Reactor {
    puerto: Puerto,
    observadores: Mutex<BTreeMap<u64, Weak<dyn Observador>>>,
    siguiente: AtomicU64,
}

static REACTOR: Una<Reactor> = Una::new();

/// Observación viva: al soltarla se cancela.
pub struct Observacion(u64);

/// Arranca el hilo. Lo llama `servicio` una vez, antes que nada más.
pub fn arrancar() -> Result<(), Error> {
    let r = Reactor { puerto: Puerto::crear()?, observadores: Mutex::new(BTreeMap::new()), siguiente: AtomicU64::new(1) };
    if REACTOR.iniciar(r).is_err() {
        return Err(Error::YaExiste);
    }
    nv::hilo::crear("reactor", 128 * 1024, Box::new(girar))?.desprender();
    Ok(())
}

fn reactor() -> &'static Reactor {
    match REACTOR.obtener() {
        Some(r) => r,
        None => panic!("linux: se usó el reactor antes de arrancarlo"),
    }
}

/// Llama a `quien.paso` cada vez que el objeto cambia y tiene alguna de
/// `senales` (`modo_espera::ACTIVIDAD`: también con cada mensaje nuevo). Quien
/// observa vuelve a mirar el objeto: varios cambios pueden llegar como uno.
pub fn observar(objeto: &Manija, senales: u32, quien: &Arc<dyn Observador>) -> Result<Observacion, Error> {
    let r = reactor();
    let clave = r.siguiente.fetch_add(1, Ordering::Relaxed);
    r.observadores.tomar().insert(clave, Arc::downgrade(quien));
    let o = Observacion(clave);
    r.puerto.observar(objeto, clave, senales, modo_espera::ACTIVIDAD)?;
    Ok(o)
}

impl Drop for Observacion {
    fn drop(&mut self) {
        let r = reactor();
        // Si el objeto ya se cerró, la espera se fue con él.
        let _ = r.puerto.cancelar_espera(self.0);
        r.observadores.tomar().remove(&self.0);
    }
}

fn girar() -> i64 {
    let r = reactor();
    loop {
        match r.puerto.esperar_varios(32, PLAZO_INFINITO) {
            Ok(paquetes) => {
                for p in paquetes {
                    let quien = r.observadores.tomar().get(&p.clave).and_then(Weak::upgrade);
                    if let Some(q) = quien {
                        q.paso(p.datos[0] as u32);
                    }
                }
            }
            Err(Error::Interrumpido | Error::PlazoVencido) => {}
            Err(e) => {
                nv::eprintln!("linux: el reactor no pudo esperar en su puerto: {} ({:?})", e.nombre(), e);
                return -(e as i64);
            }
        }
    }
}
