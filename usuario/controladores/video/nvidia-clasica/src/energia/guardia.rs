//! La guardia del ventilador: desde que quien usa la máquina lo fija, un hilo
//! del módulo comprueba que se lo siga atendiendo. Si no (servicio colgado o
//! detenido), al soltarse y si el módulo muere por un pánico, el ventilador
//! queda en su rescate: como estaba antes de tocarlo si la placa lo cuidaba
//! sola, y al máximo si ya solo lo cuidaba el módulo.

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};

use biblioteca::Error;
use biblioteca::hilo::{self, HiloUnido};
use biblioteca::sinc::{Condvar, Mutex};
use biblioteca::tiempo::{Duracion, Instante};
use controlador::fallo::{Causa, Con, Fallo};
use controlador::pci::mmio::Registros;

use super::Ventilador;

/// Cada cuánto mira el hilo, y cuánto silencio aguanta.
const PERIODO: Duracion = Duracion::desde_ms(500);
const SIN_ATENDER: Duracion = Duracion::desde_ms(3000);
const PILA: usize = 64 * 1024;

struct Turno {
    latido: Instante,
    cerrar: bool,
}

struct Rescate {
    /// Una vista de los registros del módulo, que no la mapea ni la suelta.
    regs: Registros,
    ventilador: Ventilador,
    /// Lo que se escribe al soltarlo.
    divisor: AtomicU32,
    ciclo: AtomicU32,
    armado: AtomicBool,
    /// Se soltó por silencio y todavía no se contó.
    callado: AtomicBool,
    turno: Mutex<Turno>,
    cambio: Condvar,
}

impl Rescate {
    /// No reserva memoria ni toma candados: también corre al morir por un pánico.
    fn soltar(&self) -> bool {
        let estaba = self.armado.swap(false, Ordering::AcqRel);
        if estaba {
            let (divisor, ciclo) = (self.divisor.load(Ordering::Acquire), self.ciclo.load(Ordering::Acquire));
            self.ventilador.escribir(&self.regs, divisor, ciclo);
        }
        estaba
    }
}

fn atender(r: &Rescate) -> i64 {
    let mut turno = r.turno.tomar();
    while !turno.cerrar {
        if turno.latido.transcurrido() > SIN_ATENDER && r.soltar() {
            r.callado.store(true, Ordering::Release);
        }
        turno = r.cambio.esperar_durante(turno, PERIODO).0;
    }
    r.soltar();
    0
}

/// Las guardias abiertas, para la función que corre al morir.
const CUANTAS: usize = 4;
static ABIERTAS: [AtomicPtr<Rescate>; CUANTAS] = [const { AtomicPtr::new(ptr::null_mut()) }; CUANTAS];

fn al_morir() {
    for abierta in &ABIERTAS {
        let r = abierta.load(Ordering::Acquire);
        if !r.is_null() {
            // SEGURIDAD: `Guardia::drop` borra el puntero antes de soltar lo apuntado.
            unsafe { (*r).soltar() };
        }
    }
}

/// Tiene que soltarse antes que los `Registros` de los que salió.
pub struct Guardia {
    rescate: Arc<Rescate>,
    hilo: Option<HiloUnido>,
    lugar: Option<usize>,
}

impl Guardia {
    /// Sin hilo ni lugar ante un pánico no hay guardia, y sin guardia no se fija.
    pub fn nueva(regs: &Registros, ventilador: Ventilador) -> Result<Guardia, Fallo> {
        // SEGURIDAD: la vista la usan el hilo, que `drop` une, y este objeto, que
        // se suelta antes que `regs` (ver `Nvidia`: `termico` va antes).
        let vista = unsafe { regs.parte(0, regs.largo()) };
        let rescate = Arc::new(Rescate {
            regs: vista,
            ventilador,
            divisor: AtomicU32::new(0),
            ciclo: AtomicU32::new(0),
            armado: AtomicBool::new(false),
            callado: AtomicBool::new(false),
            turno: Mutex::new(Turno { latido: Instante::ahora(), cerrar: false }),
            cambio: Condvar::new(),
        });
        let del_hilo = Arc::clone(&rescate);
        let hilo = hilo::crear("ventilador-nv", PILA, Box::new(move || atender(&del_hilo)))
            .con("HiloCrear de la guardia del ventilador")?;
        let puntero = Arc::as_ptr(&rescate).cast_mut();
        let lugar = ABIERTAS.iter().position(|a| {
            a.compare_exchange(ptr::null_mut(), puntero, Ordering::AcqRel, Ordering::Relaxed).is_ok()
        });
        let avisada = biblioteca::panico::al_morir(al_morir) && lugar.is_some();
        let guardia = Guardia { rescate, hilo: Some(hilo), lugar };
        if !avisada {
            let texto = "la guardia del ventilador no tiene lugar entre lo que corre ante un pánico";
            return Err(Fallo::nuevo(Causa::Sistema(Error::SinMemoria), texto));
        }
        Ok(guardia)
    }

    /// Desde ahora, soltarlo es escribir `divisor` y `ciclo`.
    pub fn armar(&self, divisor: u32, ciclo: u32) {
        let mut turno = self.rescate.turno.tomar();
        turno.latido = Instante::ahora();
        self.rescate.divisor.store(divisor, Ordering::Release);
        self.rescate.ciclo.store(ciclo, Ordering::Release);
        self.rescate.armado.store(true, Ordering::Release);
    }

    /// El módulo sigue atendiendo. `true` si mientras tanto se soltó por
    /// silencio; queda armada otra vez.
    pub fn latir(&self) -> bool {
        let mut turno = self.rescate.turno.tomar();
        turno.latido = Instante::ahora();
        let callado = self.rescate.callado.swap(false, Ordering::AcqRel);
        if callado {
            self.rescate.armado.store(true, Ordering::Release);
        }
        callado
    }

    /// Lo deja en su rescate y desarma la guardia.
    pub fn soltar(&self) {
        let _turno = self.rescate.turno.tomar();
        self.rescate.callado.store(false, Ordering::Release);
        self.rescate.soltar();
    }
}

impl Drop for Guardia {
    fn drop(&mut self) {
        if let Some(n) = self.lugar {
            ABIERTAS[n].store(ptr::null_mut(), Ordering::Release);
        }
        self.rescate.turno.tomar().cerrar = true;
        self.rescate.cambio.avisar_todos();
        if let Some(h) = self.hilo.take() {
            let _ = h.unir();
        }
        self.rescate.soltar();
    }
}
