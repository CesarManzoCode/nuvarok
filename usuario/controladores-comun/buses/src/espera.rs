//! Plazos y la espera de una interrupción desde el hilo que hace la transferencia.

use biblioteca::manija::Interrupcion;
use biblioteca::tiempo::{Duracion, monotonico, plazo_en};
use controlador::espera::pausa_us;

/// Lo más que se duerme de una vez esperando una interrupción: si se perdiera
/// una, la transferencia sigue mirando los registros.
const TRAMO_US: u64 = 2000;

/// Un instante en que se abandona.
#[derive(Clone, Copy)]
pub struct Plazo {
    fin: i64,
}

impl Plazo {
    pub fn ms(ms: u32) -> Plazo {
        Plazo { fin: monotonico().saturating_add(i64::from(ms.max(1)).saturating_mul(1_000_000)) }
    }

    pub fn vencido(&self) -> bool {
        monotonico() >= self.fin
    }

    pub fn restante_us(&self) -> u64 {
        u64::try_from(self.fin.saturating_sub(monotonico())).unwrap_or(0) / 1000
    }
}

/// Con interrupción se duerme hasta el disparo; sin ella se sondea corto.
pub struct Senal {
    irq: Option<Interrupcion>,
}

impl Senal {
    pub fn nueva(irq: Option<Interrupcion>) -> Senal {
        Senal { irq }
    }

    pub fn hay_interrupcion(&self) -> bool {
        self.irq.is_some()
    }

    /// Duerme hasta que algo pase o se acabe un tramo corto del plazo.
    pub fn esperar(&self, plazo: &Plazo) {
        match &self.irq {
            Some(irq) => {
                let us = plazo.restante_us().clamp(1, TRAMO_US);
                let _ = irq.esperar_disparo(plazo_en(Duracion::desde_us(us)));
            }
            None => pausa_us(20),
        }
    }

    /// Tras apagar la causa en el aparato.
    pub fn confirmar(&self) {
        if let Some(irq) = &self.irq {
            let _ = irq.confirmar();
        }
    }
}
