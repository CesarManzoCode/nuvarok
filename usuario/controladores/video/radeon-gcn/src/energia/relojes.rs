//! Los relojes y voltajes del motor en Southern y Sea Islands, por las órdenes
//! del BIOS (`SetEngineClock`, `SetVoltage`). El reloj de la memoria queda como
//! lo dejó el arranque, y por eso el voltaje nunca baja del de arranque.
//!
//! El voltaje solo se cambia donde se puede releer (Sea Islands con tarjeta,
//! `PWR_SVI2_STATUS`), nunca por encima del máximo de la tabla PowerPlay de la
//! placa, antes que el reloj al subir y después al bajar. Tras cada cambio se
//! relee y, si no quedó lo pedido, se deshace.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use super::powerplay::{Nivel, Tablas};
use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;
use crate::ordenes::Ordenes;

/// Los voltajes creíbles de un motor, en milivoltios.
const MINIMO_MV: u16 = 500;
const MAXIMO_MV: u16 = 1400;
/// El voltaje que pide el regulador: un VID de SVI2 en los bits 0 a 7.
const IX_PWR_SVI2_STATUS: u32 = 0xc020_0294;
/// Cuánto puede diferir lo releído de lo pedido: milivoltios, y por ciento del reloj.
const TOLERANCIA_MV: u16 = 25;
const TOLERANCIA_RELOJ: u32 = 2;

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
    /// El voltaje más alto que trae la tabla PowerPlay de esta placa.
    techo_mv: u16,
    /// El voltaje que había antes de subirlo, mientras está subido.
    subido: Option<u16>,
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

/// El voltaje que el regulador tiene pedido, en milivoltios.
fn voltaje_medido(mmio: &Mmio) -> Option<u16> {
    let vid = mmio.leer_smc(IX_PWR_SVI2_STATUS) & 0xff;
    // 1550 mV menos 6,25 por paso.
    let mv = (6200u32.checked_sub(vid * 25)? / 4) as u16;
    creible(mv).then_some(mv)
}

/// Fija el voltaje y lo relee.
fn fijar_voltaje(mv: u16, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<(), Fallo> {
    ordenes.voltaje_del_motor(mmio, mv)?;
    biblioteca::hilo::dormir_ns(200_000);
    match voltaje_medido(mmio) {
        Some(m) if m.abs_diff(mv) <= TOLERANCIA_MV => Ok(()),
        m => Err(Fallo::protocolo(format!(
            "se pidieron {mv} mV y el regulador tiene {}",
            m.map_or_else(|| String::from("un valor ilegible"), |m| format!("{m} mV"))
        ))),
    }
}

/// Fija el reloj del motor y lo relee.
fn fijar_reloj(khz10: u32, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<(), Fallo> {
    ordenes.reloj_del_motor(mmio, khz10)?;
    let quedo = ordenes.reloj_actual(mmio)?;
    if u64::from(quedo.abs_diff(khz10)) * 100 > u64::from(khz10) * u64::from(TOLERANCIA_RELOJ) {
        return Err(Fallo::protocolo(format!("se pidieron {} MHz y el motor va a {}", khz10 / 100, quedo / 100)));
    }
    Ok(())
}

impl Relojes {
    /// `motor_khz` es el reloj de arranque que declara el BIOS. Da también por
    /// qué no se podrá subir, si es el caso.
    pub fn nuevos(
        chip: Chip,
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
        let techo_mv = niveles.iter().map(|n| resolver(n.mv, mmio, ordenes)).max().unwrap_or(0);
        let releible = chip.familia() == Familia::Ci && !chip.integrada() && voltaje_medido(mmio).is_some();
        let motivo = if mayor.khz10 <= arranque.khz10 {
            Some("la tabla no pasa del reloj de arranque")
        } else if alto_mv == 0 || techo_mv == 0 {
            Some("no se sabe qué voltaje pide el reloj alto")
        } else if !releible {
            Some("el voltaje de este chip no se puede releer, y no se cambia a ciegas")
        } else if !ordenes.admite_voltaje() {
            Some("el BIOS no deja fijar el voltaje")
        } else {
            None
        };
        let alto = motivo.is_none().then_some(Nivel { khz10: mayor.khz10, mv: alto_mv });
        let relojes = Relojes {
            bajo: menor.khz10.min(arranque.khz10),
            arranque,
            alto,
            techo_mv,
            subido: None,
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

    /// Cambia de escalón con la gráfica sin trabajo.
    pub fn poner(&mut self, escalon: Escalon, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<(), Fallo> {
        if escalon == self.actual {
            return Ok(());
        }
        if escalon == Escalon::Alto {
            let Some(alto) = self.alto else {
                return Err(Fallo::nuevo(Causa::NoSoportado, format!("esta placa no sube del reloj de arranque")));
            };
            if let Err(f) = self.subir(alto, mmio, ordenes) {
                // Se deshace lo que se haya llegado a cambiar; el primer fallo es el que se cuenta.
                let _ = self.bajar(self.arranque.khz10, mmio, ordenes);
                // Y no se vuelve a intentar.
                self.alto = None;
                return Err(f);
            }
        } else {
            self.bajar(self.reloj(escalon), mmio, ordenes)?;
        }
        self.actual = escalon;
        Ok(())
    }

    /// El voltaje primero y el reloj después.
    fn subir(&mut self, alto: Nivel, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<(), Fallo> {
        let antes = voltaje_medido(mmio).ok_or_else(|| Fallo::protocolo("no se pudo releer el voltaje"))?;
        if antes < alto.mv {
            if alto.mv > self.techo_mv {
                return Err(Fallo::protocolo(format!(
                    "{} mV pasan del máximo de la placa ({} mV)",
                    alto.mv, self.techo_mv
                )));
            }
            self.subido = Some(antes);
            fijar_voltaje(alto.mv, mmio, ordenes)?;
        }
        fijar_reloj(alto.khz10, mmio, ordenes)
    }

    /// El reloj primero y el voltaje después.
    fn bajar(&mut self, khz10: u32, mmio: &Mmio, ordenes: &mut Ordenes) -> Result<(), Fallo> {
        fijar_reloj(khz10, mmio, ordenes)?;
        if let Some(antes) = self.subido {
            fijar_voltaje(antes.min(self.techo_mv), mmio, ordenes)?;
            self.subido = None;
        }
        self.actual = Escalon::Arranque;
        Ok(())
    }

    /// Tras una pérdida de energía la placa vuelve al arranque.
    pub fn olvidar(&mut self) {
        self.subido = None;
        self.actual = Escalon::Arranque;
    }
}
