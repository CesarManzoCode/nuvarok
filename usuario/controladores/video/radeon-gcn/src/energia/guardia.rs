//! La guardia del ventilador: mientras la curva propia lo tiene tomado, un hilo
//! del módulo con su temporizador comprueba que se lo siga atendiendo, y si no
//! (servicio sin suscriptores, detenido o colgado) devuelve el control al chip.
//! También lo devuelve al soltarse y si el programa muere por un pánico.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::sync::Arc;
use core::ptr;
use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

use biblioteca::Error;
use biblioteca::hilo::{self, HiloUnido};
use biblioteca::sinc::{Condvar, GuardaMutex, Mutex};
use biblioteca::tiempo::{Duracion, Instante};
use controlador::fallo::{Causa, Con, Fallo};

use crate::mmio::Mmio;

/// `CG_FDO_CTRL0`: en el BAR en Southern Islands y por el SMC después.
const CTRL0_SI: u32 = 0x1d5;
const CTRL0_SMC: u32 = 0xc030_0064;
/// En `CG_FDO_CTRL2`, lo que se cambia para tomar el ventilador y se repone.
pub const MODO: u32 = 7 << 11;
pub const TEMPERATURA_MINIMA: u32 = 0xff;
/// `antes` cuando el ventilador lo lleva el chip.
const SUELTO: u64 = u64::MAX;
/// Cada cuánto mira el hilo, y cuánto silencio aguanta.
const PERIODO: Duracion = Duracion::desde_ms(500);
const SIN_ATENDER: Duracion = Duracion::desde_ms(3000);
const PILA: usize = 64 * 1024;

pub struct Turno {
    latido: Instante,
    cerrar: bool,
}

pub struct Compartido {
    mmio: Mmio,
    smc: bool,
    /// `CG_FDO_CTRL2` de antes de tomar el ventilador, o `SUELTO`.
    antes: AtomicU64,
    turno: Mutex<Turno>,
    cambio: Condvar,
}

impl Compartido {
    pub fn leer(&self, n: u32) -> u32 {
        if self.smc { self.mmio.leer_smc(CTRL0_SMC + 4 * n) } else { self.mmio.leer(CTRL0_SI + n) }
    }

    pub fn escribir(&self, n: u32, v: u32) {
        if self.smc {
            self.mmio.escribir_smc(CTRL0_SMC + 4 * n, v);
        } else {
            self.mmio.escribir(CTRL0_SI + n, v);
        }
    }

    pub fn tomado(&self) -> bool {
        self.antes.load(Ordering::Acquire) != SUELTO
    }

    /// Guarda cómo estaba `CG_FDO_CTRL2`, si todavía no estaba tomado.
    pub fn tomar(&self, ctrl2: u32) {
        let _ = self.antes.compare_exchange(SUELTO, u64::from(ctrl2), Ordering::AcqRel, Ordering::Relaxed);
    }

    /// Devuelve el ventilador al control del chip. No reserva memoria ni toma
    /// candados: también corre al morir por un pánico.
    pub fn devolver(&self) {
        let antes = self.antes.swap(SUELTO, Ordering::AcqRel);
        if antes != SUELTO {
            let repuestos = MODO | TEMPERATURA_MINIMA;
            let ctrl2 = self.leer(2);
            self.escribir(2, ctrl2 & !repuestos | antes as u32 & repuestos);
        }
    }

    /// Tras perder la energía ya no hay nada que devolver.
    pub fn olvidar(&self) {
        self.antes.store(SUELTO, Ordering::Release);
    }
}

fn atender(c: &Compartido) -> i64 {
    let mut turno = c.turno.tomar();
    while !turno.cerrar {
        if turno.latido.transcurrido() > SIN_ATENDER {
            c.devolver();
        }
        turno = c.cambio.esperar_durante(turno, PERIODO).0;
    }
    c.devolver();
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
    /// Sin hilo que la atienda no hay guardia, y sin guardia no hay curva.
    pub fn nueva(mmio: &Rc<Mmio>, smc: bool) -> Result<Guardia, Fallo> {
        // SEGURIDAD: la vista la usan el hilo, que `drop` une antes de soltar
        // `mapeo`, y este objeto.
        let vista = unsafe { mmio.vista_aparte() };
        let compartido = Arc::new(Compartido {
            mmio: vista,
            smc,
            antes: AtomicU64::new(SUELTO),
            turno: Mutex::new(Turno { latido: Instante::ahora(), cerrar: false }),
            cambio: Condvar::new(),
        });
        let del_hilo = Arc::clone(&compartido);
        let hilo = hilo::crear("ventilador-gcn", PILA, Box::new(move || atender(&del_hilo)))
            .con("HiloCrear de la guardia del ventilador")?;
        let puntero = Arc::as_ptr(&compartido).cast_mut();
        let lugar = ABIERTAS.iter().position(|a| {
            a.compare_exchange(ptr::null_mut(), puntero, Ordering::AcqRel, Ordering::Relaxed).is_ok()
        });
        let avisada = biblioteca::panico::al_morir(al_morir) && lugar.is_some();
        let guardia = Guardia { compartido, hilo: Some(hilo), lugar, mapeo: Some(Rc::clone(mmio)) };
        if !avisada {
            let texto = "la guardia del ventilador no tiene lugar entre lo que corre ante un pánico";
            return Err(Fallo::nuevo(Causa::Sistema(Error::SinMemoria), texto));
        }
        Ok(guardia)
    }

    /// Los registros del ventilador, con el turno tomado y el latido al día.
    pub fn atender(&self) -> (GuardaMutex<'_, Turno>, &Compartido) {
        let mut turno = self.compartido.turno.tomar();
        turno.latido = Instante::ahora();
        (turno, &self.compartido)
    }

    pub fn soltar(&self) {
        let _turno = self.compartido.turno.tomar();
        self.compartido.devolver();
    }

    pub fn olvidar(&self) {
        self.compartido.olvidar();
    }

    pub fn tomado(&self) -> bool {
        self.compartido.tomado()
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
