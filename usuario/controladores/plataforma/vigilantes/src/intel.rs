//! El TCO de Intel. La versión 6 (Cannon Lake en adelante) tiene todo en sus
//! puertos; las anteriores guardan el bit que impide reiniciar en la
//! configuración (1), en GCS (2), en el controlador de energía (3 y 5) o en la
//! banda lateral (4, Sunrise Point).

use alloc::boxed::Box;
use alloc::string::String;

use controlador::buses::acpi::PuertosEs;
use controlador::buses::concesion::AcpiConcedido;
use controlador::pci::Registros;
use controlador::{Causa, Fallo};

use super::{Perro, dato_de};

const RECARGA: u16 = 0x00;
/// Plazo de la versión 1: 6 bits.
const PLAZO_1: u16 = 0x01;
const ESTADO1: u16 = 0x04;
const CONTROL1: u16 = 0x08;
const PLAZO: u16 = 0x12;
/// En `CONTROL1`: en la versión 6, no reiniciar; detenido; y NMI ahora, que al
/// escribirlo de vuelta se invierte.
const SIN_REINICIO: u16 = 0x0001;
const PARADO: u16 = 0x0800;
const NMI_YA: u16 = 0x0100;

pub struct Tco {
    version: u8,
    puertos: Box<dyn PuertosEs>,
    /// Registros, dónde y qué bit impide reiniciar (versiones 1 a 5).
    impide: Option<(Registros, usize, u32)>,
}

impl Tco {
    pub fn nuevo(c: &AcpiConcedido, textos: &[String]) -> Result<Tco, Fallo> {
        let falta = || Fallo::nuevo(Causa::Argumento, "el TCO se publicó sin sus datos");
        let base = dato_de(textos, "tcobase").and_then(|b| u16::try_from(b).ok()).ok_or_else(falta)?;
        let version = dato_de(textos, "version").map_or(6, |v| v as u8);
        let puertos = c.concesion.puertos(base, 0x20)?;
        let impide = match version {
            6 => None,
            1..=5 => {
                let d = dato_de(textos, "noreinicio").ok_or_else(falta)?;
                let pagina = Registros::de(c.concesion.memoria(d & !0xfff, 0x1000)?, 0x1000)?;
                let bit = match version {
                    1 | 4 => 0x02,
                    2 => 0x20,
                    _ => 0x10,
                };
                Some((pagina, (d & 0xfff) as usize, bit))
            }
            _ => return Err(falta()),
        };
        if version == 1 {
            // Que el vencimiento no lo atienda el firmware por SMI.
            let smi = dato_de(textos, "smi").and_then(|b| u16::try_from(b).ok()).ok_or_else(falta)?;
            let smi = c.concesion.puertos(smi, 4)?;
            smi.escribir32(0, smi.leer32(0)? & !0x2000)?;
        }
        Ok(Tco { version, puertos, impide })
    }

    fn control(&self) -> Result<u16, Fallo> {
        let v = self.puertos.leer16(CONTROL1)?;
        if v == 0xffff { Err(Fallo::ausente("vigilante")) } else { Ok(v & !NMI_YA) }
    }

    /// Permite o impide que el vencimiento reinicie.
    fn reinicio(&self, permitir: bool) -> Result<(), Fallo> {
        let fijo = || Fallo::nuevo(Causa::Rechazado, "el equipo no deja que el TCO reinicie (bit NO_REBOOT fijo)");
        match &self.impide {
            None => {
                let c = self.control()?;
                let c = if permitir { c & !SIN_REINICIO } else { c | SIN_REINICIO };
                self.puertos.escribir16(CONTROL1, c)?;
                if permitir && self.control()? & SIN_REINICIO != 0 {
                    return Err(fijo());
                }
            }
            Some((r, en, bit)) => {
                let v = r.leer32(*en);
                r.escribir32(*en, if permitir { v & !bit } else { v | bit });
                if permitir && r.leer32(*en) & bit != 0 {
                    return Err(fijo());
                }
            }
        }
        Ok(())
    }

    /// Segundos a pasos: de 0,6 s salvo en la versión 3, que cuenta segundos; la
    /// 1 baja dos veces antes de reiniciar.
    fn pasos(&self, s: u32) -> u16 {
        let (pasos, maximo) = match self.version {
            1 => (s * 10 / 6 / 2, 0x3f),
            3 => (s, 0x3ff),
            _ => (s * 10 / 6, 0x3ff),
        };
        pasos.clamp(4, maximo) as u16
    }
}

impl Perro for Tco {
    fn nombre(&self) -> &'static str {
        "TCO de Intel"
    }

    /// Los pasos menores de 4 se ignoran.
    fn limites(&self) -> (u32, u32) {
        match self.version {
            1 => (5, 75),
            3 => (4, 1023),
            _ => (3, 613),
        }
    }

    fn armar(&mut self, s: u32) -> Result<(), Fallo> {
        let pasos = self.pasos(s);
        let puesto = if self.version == 1 {
            let v = self.puertos.leer8(PLAZO_1)? & 0xc0 | pasos as u8;
            self.puertos.escribir8(PLAZO_1, v)?;
            u16::from(self.puertos.leer8(PLAZO_1)? & 0x3f)
        } else {
            let v = self.puertos.leer16(PLAZO)? & 0xfc00 | pasos;
            self.puertos.escribir16(PLAZO, v)?;
            self.puertos.leer16(PLAZO)? & 0x3ff
        };
        if puesto != pasos {
            return Err(Fallo::protocolo("el TCO no aceptó el plazo"));
        }
        self.reinicio(true)?;
        self.latir()?;
        let c = self.control()?;
        self.puertos.escribir16(CONTROL1, c & !PARADO)?;
        if self.control()? & PARADO != 0 {
            return Err(Fallo::protocolo("el TCO no quedó contando"));
        }
        Ok(())
    }

    fn latir(&mut self) -> Result<(), Fallo> {
        if self.version == 1 {
            // Borra el primer vencimiento para que haga falta bajar otra vez dos.
            self.puertos.escribir16(ESTADO1, 0x0008)?;
            self.puertos.escribir8(RECARGA, 0x01)
        } else {
            self.puertos.escribir16(RECARGA, 0x01)
        }
    }

    fn parar(&mut self) -> Result<(), Fallo> {
        let c = self.control()?;
        self.puertos.escribir16(CONTROL1, c | PARADO)?;
        self.reinicio(false)?;
        if self.control()? & PARADO == 0 {
            return Err(Fallo::protocolo("el TCO no se paró"));
        }
        Ok(())
    }

    fn estado(&self) -> Result<(bool, Option<u32>), Fallo> {
        let cuenta = self.control()? & PARADO == 0;
        if self.version == 1 || !cuenta {
            return Ok((cuenta, None));
        }
        let pasos = u32::from(self.puertos.leer16(RECARGA)? & 0x3ff);
        Ok((cuenta, Some(if self.version == 3 { pasos } else { pasos * 6 / 10 })))
    }
}
