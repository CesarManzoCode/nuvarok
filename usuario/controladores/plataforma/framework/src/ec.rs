//! El controlador embebido de Chrome por LPC, protocolo 3, en las Framework con
//! chip npcx. La orden va en 0x800, el byte de protocolo al puerto 0x204 y la
//! respuesta vuelve en 0x800. El mapa de memoria está en 0xE00. Fuentes: I-116.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::buses::acpi::PuertosEs;
use controlador::buses::concesion::Concesion;
use controlador::{Causa, Fallo, espera};

/// Base y cantidad de cada rango.
const PUERTOS_DE_ORDEN: (u16, u16) = (0x200, 8);
const PUERTOS_DE_PAQUETE: (u16, u16) = (0x800, 0x100);
const PUERTOS_DE_MAPA: (u16, u16) = (0xe00, 0xff);
const DATOS: u16 = 0;
const ORDEN: u16 = 4;
const OCUPADO: u8 = 0x02 | 0x04;
const PROTOCOLO_3: u8 = 0xda;
const VERSION: u8 = 3;
const CABECERA: usize = 8;
const PLAZO_NS: i64 = 1_000_000_000;
pub const MAPA_IDENTIDAD: u16 = 0x20;

pub struct Ec {
    orden: Box<dyn PuertosEs>,
    paquete: Box<dyn PuertosEs>,
    mapa: Box<dyn PuertosEs>,
}

impl Ec {
    pub fn nuevo(concesion: &dyn Concesion) -> Result<Ec, Fallo> {
        Ok(Ec {
            orden: concesion.puertos(PUERTOS_DE_ORDEN.0, PUERTOS_DE_ORDEN.1)?,
            paquete: concesion.puertos(PUERTOS_DE_PAQUETE.0, PUERTOS_DE_PAQUETE.1)?,
            mapa: concesion.puertos(PUERTOS_DE_MAPA.0, PUERTOS_DE_MAPA.1)?,
        })
    }

    pub fn mapa8(&self, en: u16) -> Result<u8, Fallo> {
        self.mapa.leer8(en)
    }

    /// Dos bytes seguidos; se leen hasta que dos lecturas coinciden, porque el
    /// controlador los cambia mientras tanto.
    pub fn mapa16(&self, en: u16) -> Result<u16, Fallo> {
        let leer = || -> Result<u16, Fallo> {
            Ok(u16::from_le_bytes([self.mapa.leer8(en)?, self.mapa.leer8(en.saturating_add(1))?]))
        };
        let mut antes = leer()?;
        for _ in 0..3 {
            let ahora = leer()?;
            if ahora == antes {
                break;
            }
            antes = ahora;
        }
        Ok(antes)
    }

    fn esperar(&self) -> Result<(), Fallo> {
        let plazo = monotonico().saturating_add(PLAZO_NS);
        loop {
            if self.orden.leer8(ORDEN)? & OCUPADO == 0 {
                return Ok(());
            }
            if monotonico() >= plazo {
                return Err(Fallo::nuevo(Causa::PlazoVencido, "el controlador embebido sigue ocupado"));
            }
            espera::pausa_us(100);
        }
    }

    /// Una orden de versión 0 y los datos que contesta.
    pub fn pedir(&self, orden: u16, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        let largo = u16::try_from(datos.len())
            .ok()
            .filter(|l| usize::from(*l) <= usize::from(PUERTOS_DE_PAQUETE.1) - CABECERA)
            .ok_or_else(|| Fallo::protocolo("orden demasiado larga"))?;
        let [o0, o1] = orden.to_le_bytes();
        let [l0, l1] = largo.to_le_bytes();
        let mut salida = alloc::vec![VERSION, 0, o0, o1, 0, 0, l0, l1];
        salida.extend_from_slice(datos);
        // La suma de todos los bytes, con el suyo, da cero.
        salida[1] = salida.iter().fold(0u8, |a, b| a.wrapping_add(*b)).wrapping_neg();

        self.esperar()?;
        for (i, b) in salida.iter().enumerate() {
            self.paquete.escribir8(i as u16, *b)?;
        }
        self.orden.escribir8(ORDEN, PROTOCOLO_3)?;
        self.esperar()?;
        let resultado = self.orden.leer8(DATOS)?;
        if resultado != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el controlador embebido contestó {} a {:#06x}", resultado, orden)));
        }

        let mut entrada = Vec::with_capacity(CABECERA);
        for i in 0..CABECERA as u16 {
            entrada.push(self.paquete.leer8(i)?);
        }
        let largo = usize::from(u16::from_le_bytes([entrada[4], entrada[5]]));
        if entrada[0] != VERSION || largo > usize::from(PUERTOS_DE_PAQUETE.1) - CABECERA {
            return Err(Fallo::protocolo(format!("respuesta mal formada a {:#06x}", orden)));
        }
        for i in CABECERA..CABECERA + largo {
            entrada.push(self.paquete.leer8(i as u16)?);
        }
        if entrada.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != 0 {
            return Err(Fallo::protocolo(format!("la suma de la respuesta a {:#06x} no cuadra", orden)));
        }
        Ok(entrada.split_off(CABECERA))
    }
}
