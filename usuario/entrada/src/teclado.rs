//! Lo que el servicio pone a los teclados de los módulos: modificadores,
//! repetición y bloqueos. Los de USB ya llegan así del servicio `usb`.

use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::entrada::luz;
use usb::{estado_tecla, pagina};

/// Como en `usb`: antes de la primera repetición y entre ellas.
const ESPERA_REPETICION: Duracion = Duracion::desde_ms(500);
const ENTRE_REPETICIONES: Duracion = Duracion::desde_ms(33);
/// Teclas apretadas a la vez que se siguen.
const MAX_APRETADAS: usize = 128;

const BLOQ_MAYUS: u16 = 0x39;
const BLOQ_DESPL: u16 = 0x47;
const BLOQ_NUM: u16 = 0x53;
const PRIMER_MODIFICADOR: u16 = 0xe0;

/// Una tecla lista para repartir.
#[derive(Clone, Copy, Debug)]
pub struct Tecla {
    pub aparato: u32,
    pub pagina: u16,
    pub uso: u16,
    /// `usb::estado_tecla::*`.
    pub estado: u8,
}

struct Repeticion {
    aparato: u32,
    pagina: u16,
    uso: u16,
    proximo: Instante,
}

pub struct Teclado {
    apretadas: Vec<(u32, u16, u16)>,
    repeticion: Option<Repeticion>,
    /// Los bloqueos encendidos (`luz::*`), comunes a todos los teclados.
    pub luces: u32,
}

impl Teclado {
    pub fn nuevo() -> Teclado {
        // El bloqueo numérico arranca puesto, como en `teclado`.
        Teclado { apretadas: Vec::new(), repeticion: None, luces: luz::BLOQ_NUM }
    }

    /// Los modificadores apretados en los teclados de los módulos.
    pub fn modificadores(&self) -> u8 {
        self.apretadas
            .iter()
            .filter(|t| t.1 == pagina::TECLADO && (PRIMER_MODIFICADOR..PRIMER_MODIFICADOR + 8).contains(&t.2))
            .fold(0, |m, t| m | 1 << (t.2 - PRIMER_MODIFICADOR))
    }

    /// Una pulsación que cambia un bloqueo; `true` si hay que repintar las luces.
    pub fn bloqueo(&mut self, pagina: u16, uso: u16) -> bool {
        if pagina != usb::pagina::TECLADO {
            return false;
        }
        let cual = match uso {
            BLOQ_MAYUS => luz::BLOQ_MAYUS,
            BLOQ_NUM => luz::BLOQ_NUM,
            BLOQ_DESPL => luz::BLOQ_DESPL,
            _ => return false,
        };
        self.luces ^= cual;
        true
    }

    /// Un cambio de una tecla de un módulo. `None` si no cambia nada.
    pub fn cambio(&mut self, aparato: u32, pagina: u16, uso: u16, presionada: bool) -> Option<Tecla> {
        let tecla = (aparato, pagina, uso);
        let estaba = self.apretadas.iter().position(|t| *t == tecla);
        let estado = match (estaba, presionada) {
            (None, true) => {
                if self.apretadas.len() >= MAX_APRETADAS {
                    return None;
                }
                self.apretadas.push(tecla);
                if pagina == usb::pagina::TECLADO && (4..PRIMER_MODIFICADOR).contains(&uso) {
                    let proximo = Instante::ahora().mas(ESPERA_REPETICION);
                    self.repeticion = Some(Repeticion { aparato, pagina, uso, proximo });
                }
                estado_tecla::PRESIONADA
            }
            (Some(i), false) => {
                self.apretadas.swap_remove(i);
                if self.repeticion.as_ref().is_some_and(|r| (r.aparato, r.pagina, r.uso) == tecla) {
                    self.repeticion = None;
                }
                estado_tecla::SOLTADA
            }
            _ => return None,
        };
        Some(Tecla { aparato, pagina, uso, estado })
    }

    /// Lo que un aparato tenía apretado, para soltarlo.
    pub fn apretadas_de(&self, aparato: u32) -> Vec<(u16, u16)> {
        self.apretadas.iter().filter(|t| t.0 == aparato).map(|t| (t.1, t.2)).collect()
    }

    pub fn proximo_plazo(&self) -> Option<Instante> {
        self.repeticion.as_ref().map(|r| r.proximo)
    }

    /// La repetición que ya toca.
    pub fn vencer(&mut self, ahora: Instante) -> Option<Tecla> {
        let r = self.repeticion.as_mut()?;
        if ahora < r.proximo {
            return None;
        }
        // Desde ahora: si el servicio se atrasó no salen en ráfaga.
        r.proximo = ahora.mas(ENTRE_REPETICIONES);
        Some(Tecla { aparato: r.aparato, pagina: r.pagina, uso: r.uso, estado: estado_tecla::REPETIDA })
    }
}
