//! La DROM: la memoria donde un aparato dice quién es y cómo están puestos sus
//! adaptadores.
//!
//! En USB4 se lee con una operación del enrutador. En un Thunderbolt es una
//! EEPROM que se lee bit a bit por un registro, salvo en el enrutador del
//! equipo, que la guarda en su NVM.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::crc::{crc8, crc32c};
use crate::dominio::Dominio;
use crate::registros::{eventos, tipo};
use crate::topologia::Ad;

/// Desde dónde cuenta el largo que trae la propia DROM.
const COMIENZO: usize = 13;
const CABECERA_TBT: usize = 22;
const CABECERA_USB4: usize = 16;

/// Bits del registro de la EEPROM.
mod eeprom {
    pub const RELOJ: u32 = 1 << 0;
    pub const ELEGIR: u32 = 1 << 1;
    pub const ENTRA: u32 = 1 << 2;
    pub const SALE: u32 = 1 << 3;
    pub const A_MANO: u32 = 1 << 4;
    pub const NO_HAY: u32 = 1 << 5;
    pub const HAY: u32 = 1 << 7;
    pub const LEER: u8 = 3;
}

fn dos(b: &[u8], en: usize) -> u16 {
    u16::from_le_bytes([b.get(en).copied().unwrap_or(0), b.get(en + 1).copied().unwrap_or(0)])
}

/// Un texto de la DROM: hasta el primer cero y sin nada que no se pueda mostrar.
fn texto(b: &[u8]) -> String {
    let fin = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..fin]).chars().filter(|c| !c.is_control()).collect::<String>().trim().into()
}

impl Dominio {
    pub(crate) fn leer_drom(&mut self, e: u32) -> Result<(), Fallo> {
        let x = self.topo.enr(e)?;
        let (usb4, raiz) = (x.es_usb4(), x.ruta == 0);
        let datos = if usb4 {
            let largo = usize::from(dos(&self.drom_usb4(e, 14, 2)?, 0) & 0xFFF) + COMIENZO;
            self.drom_usb4(e, 0, largo)?
        } else if raiz {
            let desde = u32::from(self.eeprom_desde(e)?);
            if desde == 0 {
                return Err(Fallo::no_soportado("la DROM del enrutador del equipo"));
            }
            let largo = usize::from(dos(&self.nvm_tbt(e, desde + 14, 2)?, 0) & 0xFFF) + COMIENZO;
            self.nvm_tbt(e, desde, largo)?
        } else {
            let largo = usize::from(dos(&self.eeprom_leer(e, 14, 2)?, 0) & 0x3FF) + COMIENZO;
            self.eeprom_leer(e, 0, largo)?
        };
        self.interpretar_drom(e, &datos)
    }

    /// Solo el identificador, para ver si un aparato sigue siendo el mismo.
    pub(crate) fn drom_uid(&mut self, e: u32) -> Result<u64, Fallo> {
        identificador(&self.eeprom_leer(e, 0, 9)?)
    }

    fn interpretar_drom(&mut self, e: u32, d: &[u8]) -> Result<(), Fallo> {
        let largo = usize::from(dos(d, 14) & 0xFFF);
        if d.len() < CABECERA_USB4 || largo + COMIENZO != d.len() {
            return Err(Fallo::protocolo(format!("la DROM dice medir {} bytes y se leyeron {}", largo + COMIENZO, d.len())));
        }
        let suma = u32::from_le_bytes([d[9], d[10], d[11], d[12]]);
        let hecha = crc32c(&d[COMIENZO..]);
        if suma != hecha {
            // Hay aparatos que salieron de fábrica con la suma mal y todo lo demás bien.
            self.anotar(format!("la DROM del enrutador {} no pasa su CRC ({:#010x} por {:#010x}); se usa igual", e, hecha, suma));
        }
        let cabecera = if d[COMIENZO] == 3 {
            CABECERA_USB4
        } else {
            if d[COMIENZO] != 1 {
                self.anotar(format!("DROM de revisión {} desconocida: se lee como la 1", d[COMIENZO]));
            }
            if d.len() < CABECERA_TBT {
                return Err(Fallo::protocolo("la DROM no llega a tener su encabezado"));
            }
            let uid = identificador(d)?;
            let x = self.topo.enr_mut(e)?;
            if x.uid == 0 {
                x.uid = uid;
            }
            (x.drom_marca, x.drom_modelo) = (dos(d, 16), dos(d, 18));
            CABECERA_TBT
        };
        let mut en = cabecera;
        while en < d.len() {
            let largo = usize::from(d[en]);
            let Some(entrada) = d.get(en..en + largo).filter(|x| x.len() >= 2) else {
                return Err(Fallo::protocolo(format!("una entrada de la DROM en {} mide {} y se sale", en, largo)));
            };
            let (indice, es_puerto) = (entrada[1] & 0x3F, entrada[1] & 0x80 != 0);
            if es_puerto {
                self.drom_puerto(Ad { e, p: indice }, entrada)?;
            } else {
                let x = self.topo.enr_mut(e)?;
                match indice {
                    1 => x.marca = texto(&entrada[2..]),
                    2 => x.nombre = texto(&entrada[2..]),
                    // Descriptor de producto USB4.
                    9 if x.drom_marca == 0 && x.drom_modelo == 0 && largo >= 8 => {
                        (x.drom_marca, x.drom_modelo) = (dos(entrada, 4), dos(entrada, 6));
                    }
                    _ => {}
                }
            }
            en += largo;
        }
        Ok(())
    }

    fn drom_puerto(&mut self, a: Ad, entrada: &[u8]) -> Result<(), Fallo> {
        let ultimo = self.topo.enr(a.e)?.ultimo();
        if a.p > ultimo || a.p == 0 {
            // La misma DROM sirve para chips con menos adaptadores.
            return Ok(());
        }
        if entrada[1] & 0x40 != 0 {
            self.topo.cambiar(a, |x| x.deshabilitado = true);
            return Ok(());
        }
        if self.ad1(a, 2)? & 0x00FF_FFFF != tipo::CARRIL {
            return Ok(());
        }
        let &[_, _, dos, tres, _, _, _, _] = entrada else {
            return Err(Fallo::protocolo(format!("la entrada de la DROM del carril {} mide {}", a.p, entrada.len())));
        };
        let pareja = tres & 0x3F;
        self.topo.cambiar(a, |x| {
            x.carril = dos >> 4 & 1;
            if dos & 0x80 != 0 && pareja != 0 && pareja <= ultimo && pareja != a.p {
                x.pareja = Some(pareja);
            }
        });
        Ok(())
    }

    // --- La EEPROM a mano ---

    /// Dónde empieza la DROM dentro de la EEPROM.
    fn eeprom_desde(&mut self, e: u32) -> Result<u16, Fallo> {
        let cap = self.topo.enr(e)?.cap_eventos;
        if cap == 0 {
            return Err(Fallo::no_soportado("un enrutador sin EEPROM"));
        }
        let control = self.enr1(e, cap + eventos::EEPROM)?;
        if control & eeprom::HAY == 0 || control & eeprom::NO_HAY != 0 {
            return Err(Fallo::no_soportado("un enrutador sin EEPROM"));
        }
        let desde = self.enr1(e, cap + eventos::DROM)?;
        u16::try_from(desde).map_err(|_| Fallo::protocolo(format!("la DROM empieza en {:#x}, fuera de la EEPROM", desde)))
    }

    fn eeprom_leer(&mut self, e: u32, desde: u16, largo: usize) -> Result<Vec<u8>, Fallo> {
        let desde = self.eeprom_desde(e)?.wrapping_add(desde);
        let r = self.topo.enr(e)?.cap_eventos + eventos::EEPROM;
        let mut control = self.enr1(e, r)? | eeprom::A_MANO;
        self.escribir_enr(e, r, &[control])?;
        control &= !eeprom::ELEGIR;
        self.escribir_enr(e, r, &[control])?;
        let leido = self.eeprom_dialogo(e, r, desde, largo);
        // Se suelta también si algo falló a medio camino.
        let control = self.enr1(e, r)? | eeprom::ELEGIR;
        self.escribir_enr(e, r, &[control])?;
        self.escribir_enr(e, r, &[control & !eeprom::A_MANO])?;
        leido
    }

    fn eeprom_dialogo(&mut self, e: u32, r: u32, desde: u16, largo: usize) -> Result<Vec<u8>, Fallo> {
        let mut control = self.enr1(e, r)?;
        let [alto, bajo] = desde.to_be_bytes();
        for byte in [eeprom::LEER, alto, bajo] {
            for bit in (0..8).rev() {
                control = control & !eeprom::ENTRA | if byte >> bit & 1 != 0 { eeprom::ENTRA } else { 0 };
                self.escribir_enr(e, r, &[control])?;
                self.escribir_enr(e, r, &[control | eeprom::RELOJ])?;
                self.escribir_enr(e, r, &[control])?;
            }
        }
        let mut datos = Vec::with_capacity(largo);
        for _ in 0..largo {
            let mut byte = 0u8;
            for _ in 0..8 {
                self.escribir_enr(e, r, &[control | eeprom::RELOJ])?;
                let v = self.enr1(e, r)?;
                self.escribir_enr(e, r, &[control])?;
                byte = byte << 1 | u8::from(v & eeprom::SALE != 0);
            }
            datos.push(byte);
        }
        Ok(datos)
    }
}

/// El identificador del comienzo de una DROM, comprobado.
fn identificador(d: &[u8]) -> Result<u64, Fallo> {
    let &[suma, a, b, c, d1, e, f, g, h, ..] = d else {
        return Err(Fallo::protocolo("la DROM no llega a tener identificador"));
    };
    let uid = [a, b, c, d1, e, f, g, h];
    if crc8(&uid) != suma {
        return Err(Fallo::protocolo(format!("el identificador de la DROM no pasa su CRC ({:#x} por {:#x})", crc8(&uid), suma)));
    }
    Ok(u64::from_le_bytes(uid))
}
