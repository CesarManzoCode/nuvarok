//! El controlador embebido de Chrome por LPC, protocolo 3. Con chip npcx
//! (AMD y Core Ultra) los puertos son directos; con MEC (Intel) el paquete y el
//! mapa van por una ventana de cuatro puertos. La orden va en 0x800, el byte de protocolo al puerto 0x204 y la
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

/// Por dónde se llega al paquete y al mapa de memoria.
enum Acceso {
    /// Chip npcx: puertos directos.
    Directo { paquete: Box<dyn PuertosEs>, mapa: Box<dyn PuertosEs> },
    /// Chip MEC (las Intel): por la ventana de 0x800, que el AML también usa
    /// bajo su mutex `ECMT`.
    Mec(Box<dyn Concesion>),
}

pub struct Ec {
    orden: Box<dyn PuertosEs>,
    acceso: Acceso,
}

/// La base de la ventana del MEC; el mapa de memoria queda 0x100 más allá.
const MEC: u16 = 0x800;
const MEC_MAPA: u16 = 0x100;
const MUTEX_DEL_EC: &str = "ECMT";

/// Los bytes de `desde..desde + datos.len()` de la ventana del MEC: la
/// dirección de cada cuatro va a `+2` y `+3`, y cada byte a `+4..+7`.
fn por_mec(concesion: &dyn Concesion, desde: u16, datos: &[Option<u8>]) -> Result<Vec<u8>, Fallo> {
    let mut operaciones = Vec::with_capacity(datos.len() * 2);
    for (i, valor) in datos.iter().enumerate() {
        let en = desde.saturating_add(i as u16);
        if i == 0 || en % 4 == 0 {
            // Acceso de a byte: clase 0 en los dos bits bajos.
            operaciones.push((MEC + 2, Some((en & 0xfc) as u8)));
            operaciones.push((MEC + 3, Some(((en >> 8) & 0x7f) as u8)));
        }
        operaciones.push((MEC + 4 + en % 4, *valor));
    }
    concesion.puertos_con_ec(MUTEX_DEL_EC, &operaciones)
}

/// Cuánto se mueve en cada llamada, para que quepan sus operaciones.
const TROZO: usize = 128;

impl Ec {
    pub fn nuevo(concesion: &dyn Concesion) -> Result<Ec, Fallo> {
        Ok(Ec {
            orden: concesion.puertos(PUERTOS_DE_ORDEN.0, PUERTOS_DE_ORDEN.1)?,
            acceso: Acceso::Directo {
                paquete: concesion.puertos(PUERTOS_DE_PAQUETE.0, PUERTOS_DE_PAQUETE.1)?,
                mapa: concesion.puertos(PUERTOS_DE_MAPA.0, PUERTOS_DE_MAPA.1)?,
            },
        })
    }

    /// El de una Framework con chip MEC.
    pub fn mec(concesion: Box<dyn Concesion>) -> Result<Ec, Fallo> {
        Ok(Ec { orden: concesion.puertos(PUERTOS_DE_ORDEN.0, PUERTOS_DE_ORDEN.1)?, acceso: Acceso::Mec(concesion) })
    }

    fn mandar_paquete(&self, salida: &[u8]) -> Result<(), Fallo> {
        match &self.acceso {
            Acceso::Directo { paquete, .. } => {
                for (i, b) in salida.iter().enumerate() {
                    paquete.escribir8(i as u16, *b)?;
                }
            }
            Acceso::Mec(c) => {
                for (n, trozo) in salida.chunks(TROZO).enumerate() {
                    let datos: Vec<Option<u8>> = trozo.iter().map(|b| Some(*b)).collect();
                    por_mec(c.as_ref(), (n * TROZO) as u16, &datos)?;
                }
            }
        }
        Ok(())
    }

    /// `largo` bytes de la respuesta desde `en`.
    fn leer_paquete(&self, en: usize, largo: usize) -> Result<Vec<u8>, Fallo> {
        let mut r = Vec::with_capacity(largo);
        match &self.acceso {
            Acceso::Directo { paquete, .. } => {
                for i in en..en + largo {
                    r.push(paquete.leer8(i as u16)?);
                }
            }
            Acceso::Mec(c) => {
                while r.len() < largo {
                    let n = TROZO.min(largo - r.len());
                    r.extend(por_mec(c.as_ref(), (en + r.len()) as u16, &alloc::vec![None; n])?);
                }
            }
        }
        if r.len() != largo {
            return Err(Fallo::protocolo("faltan bytes de la respuesta"));
        }
        Ok(r)
    }

    pub fn mapa8(&self, en: u16) -> Result<u8, Fallo> {
        match &self.acceso {
            Acceso::Directo { mapa, .. } => mapa.leer8(en),
            Acceso::Mec(c) => por_mec(c.as_ref(), MEC_MAPA + en, &[None])?.first().copied().ok_or_else(|| Fallo::protocolo("sin dato")),
        }
    }

    /// Dos bytes seguidos; se leen hasta que dos lecturas coinciden, porque el
    /// controlador los cambia mientras tanto.
    pub fn mapa16(&self, en: u16) -> Result<u16, Fallo> {
        let leer = || -> Result<u16, Fallo> {
            Ok(u16::from_le_bytes([self.mapa8(en)?, self.mapa8(en.saturating_add(1))?]))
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
        self.mandar_paquete(&salida)?;
        self.orden.escribir8(ORDEN, PROTOCOLO_3)?;
        self.esperar()?;
        let resultado = self.orden.leer8(DATOS)?;
        if resultado != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el controlador embebido contestó {} a {:#06x}", resultado, orden)));
        }

        let mut entrada = self.leer_paquete(0, CABECERA)?;
        let largo = usize::from(u16::from_le_bytes([entrada[4], entrada[5]]));
        if entrada[0] != VERSION || largo > usize::from(PUERTOS_DE_PAQUETE.1) - CABECERA {
            return Err(Fallo::protocolo(format!("respuesta mal formada a {:#06x}", orden)));
        }
        entrada.extend(self.leer_paquete(CABECERA, largo)?);
        if entrada.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != 0 {
            return Err(Fallo::protocolo(format!("la suma de la respuesta a {:#06x} no cuadra", orden)));
        }
        Ok(entrada.split_off(CABECERA))
    }
}
