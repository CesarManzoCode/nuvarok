//! Los avisos de un controlador: cómo se entera de que su aparato hizo algo.
//!
//! El servicio tiene un puerto y le reserva a cada controlador `POR_APARATO`
//! claves seguidas en él. El controlador numera sus avisos desde 0 (una
//! interrupción, una transferencia USB que terminó, un hilo suyo que acabó
//! algo) y los ata con `vincular`, `observar` o `avisar`. Cuando llega uno, el
//! servicio llama a su controlador con ese número y el paquete.

use alloc::format;

use biblioteca::manija::Interrupcion;
use biblioteca::{Manija, Puerto};

use crate::fallo::{Causa, Con, Fallo};

/// Claves que un servicio reserva para cada aparato.
pub const POR_APARATO: u32 = 256;

pub struct Avisos {
    puerto: Puerto,
    base: u64,
}

impl Avisos {
    /// Los avisos `base..base + POR_APARATO` de `puerto`. Lo usa el servicio.
    pub fn nuevos(puerto: &Puerto, base: u64) -> Result<Avisos, Fallo> {
        let copia = puerto.duplicar_igual().con("ManijaDuplicar del puerto del servicio")?;
        Ok(Avisos { puerto: Puerto::desde_manija(copia), base })
    }

    /// Otra copia, para dársela a un hilo propio.
    pub fn duplicar(&self) -> Result<Avisos, Fallo> {
        Avisos::nuevos(&self.puerto, self.base)
    }

    /// El puerto del servicio, para lo que pida uno. Solo con claves de `clave`.
    pub fn puerto(&self) -> &Puerto {
        &self.puerto
    }

    /// La clave en el puerto del aviso `numero`.
    pub fn clave(&self, numero: u32) -> Result<u64, Fallo> {
        if numero >= POR_APARATO {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el aviso {} pasa de los {} de un aparato", numero, POR_APARATO)));
        }
        Ok(self.base + u64::from(numero))
    }

    /// Cada disparo de `irq` llega como aviso `numero`. Tras atenderlo hay que
    /// llamar a `Interrupcion::confirmar` para que vuelva a disparar.
    pub fn vincular(&self, numero: u32, irq: &Interrupcion) -> Result<(), Fallo> {
        irq.vincular(&self.puerto, self.clave(numero)?).con("InterrupcionVincular")
    }

    /// Las señales de cualquier objeto (`modo_espera::*`) llegan como aviso `numero`.
    pub fn observar(&self, numero: u32, objeto: &Manija, senales: u32, modo: u32) -> Result<(), Fallo> {
        self.puerto.observar(objeto, self.clave(numero)?, senales, modo).con("ObjetoEsperarAsincrono")
    }

    /// Deja de observar lo atado al aviso `numero`.
    pub fn cancelar(&self, numero: u32) {
        if let Ok(clave) = self.clave(numero) {
            let _ = self.puerto.cancelar_espera(clave);
        }
    }

    /// Manda el aviso `numero` con cuatro datos; desde cualquier hilo.
    pub fn avisar(&self, numero: u32, datos: [u64; 4]) -> Result<(), Fallo> {
        self.puerto.encolar_usuario(self.clave(numero)?, datos).con("PuertoEncolar")
    }
}
