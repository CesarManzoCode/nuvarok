//! Los relojes y voltajes del motor en Southern y Sea Islands con tarjeta
//! propia, por las órdenes del BIOS (`SetEngineClock`, `SetVoltage`). El reloj
//! de la memoria queda como lo dejó el arranque, y por eso el voltaje nunca
//! baja del de arranque.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use super::powerplay::{Nivel, Tablas};
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

/// Los voltajes creíbles de un motor, en milivoltios.
const MINIMO_MV: u16 = 500;
const MAXIMO_MV: u16 = 1400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Escalon {
    Bajo,
    Arranque,
    Alto,
}

pub struct Relojes {
    bajo: u32,
    arranque: Nivel,
    /// Solo si se sabe subir con seguridad.
    alto: Option<Nivel>,
    pub actual: Escalon,
}

fn creible(mv: u16) -> bool {
    (MINIMO_MV..=MAXIMO_MV).contains(&mv)
}

/// Cambia un identificador de fuga por sus milivoltios; 0 si no se puede.
fn resolver(mv: u16, mmio: &Mmio, ordenes: &mut Ordenes) -> u16 {
    let mv = if mv >= 0xff00 { ordenes.voltaje_de_fuga(mmio, mv).unwrap_or(0) } else { mv };
    if creible(mv) { mv } else { 0 }
}

impl Relojes {
    /// `motor_khz` es el reloj de arranque que declara el BIOS. Da también por
    /// qué no se podrá subir, si es el caso.
    pub fn nuevos(
        tablas: &Tablas,
        motor_khz: u32,
        mmio: &Mmio,
        ordenes: &mut Ordenes,
    ) -> Result<(Relojes, Option<String>), Fallo> {
        let niveles: Vec<Nivel> = tablas.niveles();
        let (Some(menor), Some(mayor)) = (niveles.first().copied(), niveles.last().copied()) else {
            return Err(Fallo::protocolo("PowerPlay no trae niveles de reloj"));
        };
        let mut arranque = tablas.arranque().unwrap_or(Nivel { khz10: motor_khz / 10, mv: 0 });
        if arranque.khz10 == 0 {
            return Err(Fallo::protocolo("no se sabe el reloj de arranque"));
        }
        arranque.mv = resolver(arranque.mv, mmio, ordenes);
        let alto_mv = resolver(mayor.mv, mmio, ordenes);
        let motivo = if mayor.khz10 <= arranque.khz10 {
            Some("la tabla no pasa del reloj de arranque")
        } else if arranque.mv == 0 || alto_mv == 0 {
            Some("no se sabe qué voltaje pide el reloj alto")
        } else if !ordenes.admite_voltaje() {
            Some("el BIOS no deja fijar el voltaje")
        } else {
            None
        };
        let alto = motivo.is_none().then_some(Nivel { khz10: mayor.khz10, mv: alto_mv.max(arranque.mv) });
        let relojes = Relojes {
            bajo: menor.khz10.min(arranque.khz10),
            arranque,
            alto,
            actual: Escalon::Arranque,
        };
        Ok((relojes, motivo.map(String::from)))
    }

    pub fn puede_subir(&self) -> bool {
        self.alto.is_some()
    }

    /// Los relojes de los tres escalones, en decenas de kHz.
    pub fn reloj(&self, escalon: Escalon) -> u32 {
        match escalon {
            Escalon::Bajo => self.bajo,
            Escalon::Arranque => self.arranque.khz10,
            Escalon::Alto => self.alto.map_or(self.arranque.khz10, |n| n.khz10),
        }
    }

    /// Cambia de escalón con la gráfica sin trabajo: al subir, el voltaje
    /// primero; al bajar, el reloj primero.
    pub fn poner(&mut self, escalon: Escalon, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<(), Fallo> {
        if escalon == self.actual {
            return Ok(());
        }
        match (escalon, self.alto) {
            (Escalon::Alto, None) => {
                return Err(Fallo::nuevo(Causa::NoSoportado, format!("esta placa no sube del reloj de arranque")));
            }
            (Escalon::Alto, Some(alto)) => {
                ordenes.voltaje_del_motor(mmio, alto.mv)?;
                ordenes.reloj_del_motor(mmio, alto.khz10)?;
            }
            _ => {
                ordenes.reloj_del_motor(mmio, self.reloj(escalon))?;
                if self.actual == Escalon::Alto {
                    ordenes.voltaje_del_motor(mmio, self.arranque.mv)?;
                }
            }
        }
        self.actual = escalon;
        Ok(())
    }

    /// Tras una pérdida de energía la placa vuelve al arranque.
    pub fn olvidar(&mut self) {
        self.actual = Escalon::Arranque;
    }
}
