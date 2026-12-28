//! La guardia del ventilador: mientras está tomado, un hilo del módulo
//! comprueba que se lo siga atendiendo, y si no (servicio detenido o colgado)
//! lo devuelve a su automático. También lo devuelve al soltarse y si el
//! programa muere por un pánico.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::sync::Arc;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use biblioteca::hilo::{self, HiloUnido};
use biblioteca::sinc::{Condvar, Mutex};
use biblioteca::tiempo::{Duracion, Instante};

use crate::base::registros::Mmio;
use crate::interfaz::{Falla, R};

/// Cada cuánto mira el hilo, y cuánto silencio aguanta.
const PERIODO: Duracion = Duracion::desde_ms(500);
const SIN_ATENDER: Duracion = Duracion::desde_ms(5_000);
/// Lo que se espera al procesador de energía.
const PLAZO: Duracion = Duracion::desde_ms(100);
const PILA: usize = 64 * 1024;

/// Lo que hay que escribir para devolver el ventilador, con cada registro en
/// bytes dentro del BAR.
#[derive(Clone, Copy)]
pub struct Devolucion {
    /// `CG_FDO_CTRL0` y `CTRL2`, con lo que valían antes de tomarlo.
    pub registros: [(usize, u32); 2],
    /// El buzón del procesador de energía (orden, dato y respuesta) y los
    /// mensajes, con su argumento, que le devuelven el ventilador.
    pub mensajes: Option<([usize; 3], [Option<(u32, u32)>; 2])>,
}

struct Turno {
    latido: Instante,
    cerrar: bool,
}

struct Compartido {
    /// El BAR de registros, que `Guardia` mantiene mapeado.
    base: usize,
    largo: usize,
    como: Devolucion,
    tomado: AtomicBool,
    /// Se devolvió por silencio y nadie lo ha vuelto a tomar.
    por_silencio: AtomicBool,
    turno: Mutex<Turno>,
    cambio: Condvar,
}

impl Compartido {
    fn registro(&self, en: usize) -> Option<*mut u32> {
        let cabe = en % 4 == 0 && en.checked_add(4).is_some_and(|fin| fin <= self.largo);
        cabe.then(|| (self.base + en) as *mut u32)
    }

    fn leer(&self, en: usize) -> u32 {
        // SEGURIDAD: dentro del mapeo del BAR, que vive mientras la guardia.
        self.registro(en).map_or(u32::MAX, |r| unsafe { r.read_volatile() })
    }

    fn escribir(&self, en: usize, valor: u32) {
        if let Some(r) = self.registro(en) {
            // SEGURIDAD: como en `leer`.
            unsafe { r.write_volatile(valor) }
        }
    }

    fn esperar_respuesta(&self, respuesta: usize) {
        let desde = Instante::ahora();
        while self.leer(respuesta) == 0 && desde.transcurrido() < PLAZO {
            core::hint::spin_loop();
        }
    }

    /// No reserva memoria ni toma candados: también corre al morir por un
    /// pánico.
    fn devolver(&self) {
        if !self.tomado.swap(false, Ordering::AcqRel) {
            return;
        }
        for (en, valor) in self.como.registros {
            self.escribir(en, valor);
        }
        let Some(([orden, dato, respuesta], mensajes)) = self.como.mensajes else { return };
        for (mensaje, argumento) in mensajes.into_iter().flatten() {
            self.esperar_respuesta(respuesta);
            self.escribir(respuesta, 0);
            self.escribir(dato, argumento);
            self.escribir(orden, mensaje);
            self.esperar_respuesta(respuesta);
        }
    }
}

fn vigilar(c: &Compartido) -> i64 {
    let mut turno = c.turno.tomar();
    while !turno.cerrar {
        if c.tomado.load(Ordering::Acquire) && turno.latido.transcurrido() > SIN_ATENDER {
            c.por_silencio.store(true, Ordering::Release);
            c.devolver();
        }
        turno = c.cambio.esperar_durante(turno, PERIODO).0;
    }
    0
}

/// Las guardias abiertas, para la función que corre al morir.
const CUANTAS: usize = 4;
static ABIERTAS: [AtomicPtr<Compartido>; CUANTAS] = [const { AtomicPtr::new(ptr::null_mut()) }; CUANTAS];

fn al_morir() {
    for abierta in &ABIERTAS {
        let c = abierta.load(Ordering::Acquire);
        if !c.is_null() {
            // SEGURIDAD: `Guardia::drop` borra el puntero antes de soltar lo apuntado.
            unsafe { (*c).devolver() };
        }
    }
}

pub struct Guardia {
    compartido: Arc<Compartido>,
    hilo: Option<HiloUnido>,
    lugar: Option<usize>,
    /// Mantiene el mapeo que usa `compartido`. Va al final.
    mapeo: Option<Rc<Mmio>>,
}

impl Guardia {
    /// Antes de tomar el ventilador: sin hilo que lo vigile no se toma.
    pub fn nueva(mmio: &Rc<Mmio>, como: Devolucion) -> R<Guardia> {
        let (base, largo) = mmio.vista_del_bar();
        let compartido = Arc::new(Compartido {
            base,
            largo,
            como,
            tomado: AtomicBool::new(true),
            por_silencio: AtomicBool::new(false),
            turno: Mutex::new(Turno { latido: Instante::ahora(), cerrar: false }),
            cambio: Condvar::new(),
        });
        let del_hilo = Arc::clone(&compartido);
        let hilo = hilo::crear("ventilador-amdgpu", PILA, Box::new(move || vigilar(&del_hilo)))
            .map_err(|e| Falla::nueva(format!("no se pudo crear la guardia del ventilador: {} ({:?})", e.nombre(), e)))?;
        let puntero = Arc::as_ptr(&compartido).cast_mut();
        let lugar = ABIERTAS.iter().position(|a| {
            a.compare_exchange(ptr::null_mut(), puntero, Ordering::AcqRel, Ordering::Relaxed).is_ok()
        });
        let avisada = biblioteca::panico::al_morir(al_morir) && lugar.is_some();
        let guardia = Guardia { compartido, hilo: Some(hilo), lugar, mapeo: Some(Rc::clone(mmio)) };
        if !avisada {
            guardia.olvidar();
            return Err(Falla::nueva("la guardia del ventilador no tiene lugar entre lo que corre ante un pánico"));
        }
        Ok(guardia)
    }

    /// El latido. `true` si por silencio ya lo había devuelto y hay que
    /// tomarlo otra vez; desde aquí vuelve a contarse como tomado.
    pub fn atender(&self) -> bool {
        self.compartido.turno.tomar().latido = Instante::ahora();
        let devuelto = self.compartido.por_silencio.swap(false, Ordering::AcqRel);
        self.compartido.tomado.store(true, Ordering::Release);
        devuelto
    }

    /// El ventilador ya está otra vez en automático: no hay nada que devolver.
    pub fn olvidar(&self) {
        self.compartido.tomado.store(false, Ordering::Release);
    }
}

impl Drop for Guardia {
    fn drop(&mut self) {
        if let Some(n) = self.lugar {
            ABIERTAS[n].store(ptr::null_mut(), Ordering::Release);
        }
        self.compartido.turno.tomar().cerrar = true;
        self.compartido.cambio.avisar_todos();
        let unido = self.hilo.take().is_none_or(|h| h.unir().is_ok());
        self.compartido.devolver();
        if !unido {
            // El hilo puede seguir usando la vista: el mapeo no se suelta.
            core::mem::forget(self.mapeo.take());
        }
    }
}
