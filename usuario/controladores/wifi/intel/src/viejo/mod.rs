//! El trato con los firmware de 7000 a 9000. Hablan de MAC con todo adentro, de
//! uniones entre un MAC y un canal y de cuotas de aire; las colas son fijas y las
//! elige el equipo, igual que las tasas y los números de secuencia.

use alloc::format;
use alloc::vec::Vec;

use intel_wifi::transporte::Trato;

use crate::chip::{CONTEXTOS, Chip};

mod arranque;
pub mod claves;
mod envio;
mod estaciones;
mod mac;
mod nvm;
mod recepcion;

/// Cómo se habla con todos los de 7000 a 9000.
pub fn trato() -> Trato {
    Trato { cola_ordenes: 0, fifo_ordenes: 7, cabecera_ancha: true, saluda_reinicio: false, activa_planificador: true, pnvm_en_trozos: false }
}

/// Un trozo de la calibración que hace el firmware de arranque y que hay que darle
/// al de trabajo.
struct Calibrado {
    tipo: u16,
    grupo: u16,
    datos: Vec<u8>,
}

/// Lo que solo hace falta llevar con estos firmware.
#[derive(Default)]
pub struct Viejo {
    /// La estación con que el firmware busca.
    pub auxiliar: Option<u8>,
    /// Los µs que se frena cada envío por calor.
    pub freno: u32,
    /// Los que se frena siempre, por lo que el equipo le deja gastar.
    pub freno_min: u32,
    calibrado: Vec<Calibrado>,
    /// Los lugares de clave del chip en uso.
    llaves: u16,
    /// El tiempo de canal reservado: el MAC y el número que le dio el firmware.
    reservas: Vec<(u8, u32)>,
    /// Los MAC de punto de acceso que ya se le dieron al firmware.
    puntos: u8,
    /// Los MAC unidos a cada contexto de canal.
    uniones: [u8; CONTEXTOS],
    /// El reparto del aire que rige: contexto y cuota.
    cuotas: Vec<(u8, u32)>,
    /// Desde qué reloj cuenta sus balizas cada MAC de punto.
    horas: [u32; 8],
    /// Cuál tabla de tasas usa cada estación, para reconocerla en las respuestas.
    colores: [u8; 32],
}

impl Viejo {
    /// El firmware se paró: solo queda la calibración, que no cambia.
    pub fn olvidar(&mut self) {
        *self = Viejo { calibrado: core::mem::take(&mut self.calibrado), ..Viejo::default() };
    }
}

impl Chip {
    /// Cada segundo: las tasas de las estaciones por las que pasa poco.
    pub fn revisar_viejo(&mut self, ahora: i64) {
        for k in 0..self.estaciones.len() {
            self.decidir_tasa(k, ahora);
        }
    }

    /// Hace las cuentas de una estación y, si la tabla cambió, se la da al firmware.
    fn decidir_tasa(&mut self, k: usize, ahora: i64) {
        let Some(s) = self.estaciones.get_mut(k) else { return };
        if s.escala.as_mut().is_some_and(|e| e.decidir(ahora))
            && let Err(f) = self.mandar_tabla(k, false)
        {
            self.diario.avisar(format!("cambiar las tasas: {}", f));
        }
    }
}
