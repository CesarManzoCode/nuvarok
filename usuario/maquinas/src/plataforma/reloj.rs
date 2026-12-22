//! El tiempo de la máquina virtual y el hilo que despierta a los
//! temporizadores de los aparatos.
//!
//! El tiempo virtual es el monotónico del anfitrión menos lo que la máquina
//! estuvo en pausa: en pausa no avanza, así los temporizadores del invitado no
//! se acumulan.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use biblioteca::sinc::{Condvar, Mutex};
use biblioteca::tiempo;

/// Sin congelar.
const CORRE: i64 = i64::MIN;

/// Reloj virtual y aviso de cambios de plazo.
pub struct Reloj {
    /// Nanosegundos monotónicos que se restan (suma de las pausas).
    desfase: AtomicI64,
    /// Instante virtual detenido durante una pausa, o `CORRE`.
    congelado: AtomicI64,
    /// Cuenta de cambios: el hilo de temporizadores no se duerme si cambió.
    cambios: Mutex<u64>,
    aviso: Condvar,
    fin: AtomicBool,
}

/// Algo de la placa que hace cosas a una hora.
pub trait Temporizado: Send + Sync {
    /// Próximo instante virtual en que hay que llamar a `vencer`.
    fn proximo(&self) -> Option<i64>;
    /// `ahora` alcanzó (o pasó) el instante que dio `proximo`.
    fn vencer(&self, ahora: i64);
}

impl Reloj {
    pub fn nuevo() -> Reloj {
        Reloj {
            desfase: AtomicI64::new(0),
            congelado: AtomicI64::new(CORRE),
            cambios: Mutex::new(0),
            aviso: Condvar::new(),
            fin: AtomicBool::new(false),
        }
    }

    /// Instante virtual en nanosegundos.
    pub fn ahora(&self) -> i64 {
        match self.congelado.load(Ordering::Acquire) {
            CORRE => tiempo::monotonico() - self.desfase.load(Ordering::Acquire),
            detenido => detenido,
        }
    }

    pub fn pausar(&self) {
        if self.congelado.load(Ordering::Acquire) == CORRE {
            self.congelado.store(self.ahora(), Ordering::Release);
        }
        self.avisar();
    }

    /// Sigue el tiempo desde donde se detuvo; devuelve lo que duró la pausa.
    pub fn reanudar(&self) -> i64 {
        let detenido = self.congelado.load(Ordering::Acquire);
        if detenido == CORRE {
            return 0;
        }
        let nuevo = tiempo::monotonico() - detenido;
        let pausa = nuevo - self.desfase.swap(nuevo, Ordering::AcqRel);
        self.congelado.store(CORRE, Ordering::Release);
        self.avisar();
        pausa
    }

    /// Un aparato cambió su próximo plazo.
    pub fn avisar(&self) {
        *self.cambios.tomar() += 1;
        self.aviso.avisar_todos();
    }

    /// Termina `atender`.
    pub fn terminar(&self) {
        self.fin.store(true, Ordering::Release);
        self.avisar();
    }

    /// El hilo de temporizadores: duerme hasta el plazo más cercano y llama a
    /// los que vencieron. Vuelve tras `terminar`.
    pub fn atender(&self, aparatos: &[Arc<dyn Temporizado>]) {
        while !self.fin.load(Ordering::Acquire) {
            let visto = *self.cambios.tomar();
            let detenido = self.congelado.load(Ordering::Acquire) != CORRE;
            let mut proximo: Option<i64> = None;
            if !detenido {
                let ahora = self.ahora();
                let vencidos: Vec<&Arc<dyn Temporizado>> =
                    aparatos.iter().filter(|a| a.proximo().is_some_and(|p| p <= ahora)).collect();
                if !vencidos.is_empty() {
                    for aparato in vencidos {
                        aparato.vencer(ahora);
                    }
                    continue;
                }
                proximo = aparatos.iter().filter_map(|a| a.proximo()).min();
            }
            let cambios = self.cambios.tomar();
            if *cambios != visto || self.fin.load(Ordering::Acquire) {
                continue;
            }
            match proximo {
                Some(virtual_) => {
                    let real = virtual_.saturating_add(self.desfase.load(Ordering::Acquire));
                    drop(self.aviso.esperar_hasta(cambios, real));
                }
                None => drop(self.aviso.esperar(cambios)),
            }
        }
    }
}

impl Default for Reloj {
    fn default() -> Reloj {
        Reloj::nuevo()
    }
}
