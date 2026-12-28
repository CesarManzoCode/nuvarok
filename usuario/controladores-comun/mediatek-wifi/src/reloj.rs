//! El temporizador de los plazos cortos de un módulo (el paso de canal de una
//! búsqueda, el repaso de un detector de radar): sin él habría que esperar a la
//! vigilancia de cada segundo.

use biblioteca::interfaz::{modo_espera, senales};
use biblioteca::manija::Temporizador;
use controlador::Avisos;

/// El número del aviso del reloj.
pub const AVISO_RELOJ: u32 = 5;

pub struct Reloj {
    reloj: Option<Temporizador>,
    /// El plazo ya pedido.
    puesto: i64,
}

impl Reloj {
    pub fn nuevo() -> Reloj {
        Reloj { reloj: Temporizador::crear().ok(), puesto: 0 }
    }

    /// Pide el aviso para `plazo` (reloj monótono, ns). Devuelve false la vez en
    /// que no se puede: después ya no se intenta.
    pub fn armar(&mut self, avisos: &Avisos, plazo: i64) -> bool {
        let Some(reloj) = &self.reloj else { return true };
        if self.puesto == plazo && biblioteca::tiempo::monotonico() < plazo {
            return true;
        }
        avisos.cancelar(AVISO_RELOJ);
        let bien = reloj.armar(plazo, 1_000_000).is_ok()
            && avisos.observar(AVISO_RELOJ, reloj, senales::VENCIDO, modo_espera::UNA_VEZ).is_ok();
        if bien {
            self.puesto = plazo;
        } else {
            self.reloj = None;
        }
        bien
    }
}
