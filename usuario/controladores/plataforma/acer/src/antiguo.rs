//! Las radios de las Acer (y Gateway y Packard Bell) por los bloques WMI de
//! antes de las Predator: el de la tercera generación (estado de dispositivos),
//! el de la segunda (un método por radio) y el primero (`AMW0`, que manda por
//! WMI y se lee en el controlador embebido). Fuentes: I-116.

use alloc::boxed::Box;
use alloc::vec::Vec;

use controlador::buses::concesion::{Concesion, Embebido};
use controlador::{Causa, Fallo};
use marcas::{bytes, fuera, le16, le32};
use wmi::Wmi;

pub const AMW0: &str = "67C3371D-95A3-4C37-BB61-DD47B491DAAB";
pub const WMID: &str = "6AF4F258-B401-42FD-BE91-3D4AC2D7C0D3";
const WMID_HAY: &str = "95764E09-FB56-4E83-B31A-37761F60994A";
pub const WMID_3: &str = "61EF69EA-865C-4BC3-A502-A0DEBA0CB531";

/// El método de `AMW0` y su orden de escribir.
const AMW0_METODO: u32 = 1;
const AMW0_ESCRIBIR: u32 = 0x9610;
/// Dónde dice el controlador embebido cómo están las radios.
const AMW0_ESTADO: u8 = 0x0a;
const FIRMAS: [&str; 3] = ["Acer", "Gateway", "Packard Bell"];

/// Una radio en cada generación.
struct Cual {
    nombre: &'static str,
    /// Bit en los mapas de la tercera.
    tercera: u16,
    /// Métodos de leer y fijar, y bits del mapa de capacidades, de la segunda.
    segunda: (u32, u32, u32),
    /// Selector y bit del registro, del primero (no tiene red móvil).
    primera: Option<(u32, u8)>,
}

const RADIOS: [Cual; 3] = [
    Cual { nombre: "wifi", tercera: 1 << 0, segunda: (1, 4, 0x07), primera: Some((0x35, 2)) },
    Cual { nombre: "bluetooth", tercera: 1 << 11, segunda: (2, 5, 0x10), primera: Some((0x34, 4)) },
    Cual { nombre: "red móvil", tercera: 1 << 6, segunda: (10, 11, 0x40), primera: None },
];

enum Forma {
    /// El mapa de radios y el número de la tecla, de la tabla 0xAA del SMBIOS.
    Tercera { mapa: u16, tecla: u8 },
    Segunda,
    Primera(Box<dyn Embebido>),
}

pub struct Radios {
    forma: Forma,
    /// Índices en `RADIOS` de las que hay.
    hay: Vec<u8>,
}

/// La estructura 0xAA del SMBIOS de Acer: mapa de radios y número de tecla.
fn tabla_aa(tabla: &[u8]) -> Option<(u16, u8)> {
    let mut resto = tabla;
    while let [tipo, largo, ..] = *resto {
        let largo = usize::from(largo);
        if largo < 4 || tipo == 127 {
            break;
        }
        let (formada, cola) = resto.split_at_checked(largo)?;
        if tipo == 0xaa {
            return Some((le16(formada, 4)?, *formada.get(14)?));
        }
        let fin = cola.windows(2).position(|w| w == [0, 0])?;
        resto = &cola[fin + 2..];
    }
    None
}

impl Radios {
    pub fn buscar(wmi: &Wmi, concesion: &dyn Concesion) -> Result<Option<Radios>, Fallo> {
        let aa = concesion.smbios().ok().and_then(|t| tabla_aa(&t));
        let forma = if wmi.tiene(WMID_3) {
            let Some((mapa, tecla)) = aa else { return Ok(None) };
            Forma::Tercera { mapa, tecla }
        } else if wmi.tiene(WMID) && wmi.tiene(WMID_HAY) {
            Forma::Segunda
        } else if wmi.tiene(AMW0) {
            let marca = marcas::equipo_smbios(concesion)?.fabricante;
            // Hay otras marcas con este mismo bloque y otros registros.
            if !FIRMAS.iter().any(|f| marca.starts_with(f)) {
                return Ok(None);
            }
            Forma::Primera(concesion.embebido()?)
        } else {
            return Ok(None);
        };
        let mapa = match &forma {
            Forma::Tercera { mapa, .. } => u32::from(*mapa),
            Forma::Segunda => {
                let v = wmi.consultar(WMID_HAY, 0)?;
                match marcas::entero(&v) {
                    Ok(n) => n as u32,
                    Err(_) => le32(&bytes(v)?, 0).ok_or_else(|| Fallo::protocolo("mapa de radios corto"))?,
                }
            }
            Forma::Primera(_) => 0,
        };
        let mut hay = Vec::new();
        for (i, r) in RADIOS.iter().enumerate() {
            let si = match &forma {
                Forma::Tercera { .. } => mapa & u32::from(r.tercera) != 0,
                Forma::Segunda => mapa & r.segunda.2 != 0,
                // Se le pregunta al firmware si tiene cada una.
                Forma::Primera(_) => match r.primera {
                    Some((selector, _)) => amw0(wmi, (0xa2 << 8) | selector)? & 1 != 0,
                    None => false,
                },
            };
            if si {
                hay.push(i as u8);
            }
        }
        Ok((!hay.is_empty()).then_some(Radios { forma, hay }))
    }

    pub fn hay(&self) -> impl Iterator<Item = (u8, &'static str)> + '_ {
        self.hay.iter().filter_map(|i| RADIOS.get(usize::from(*i)).map(|r| (*i, r.nombre)))
    }

    /// El estado de los dispositivos en la tercera generación.
    fn dispositivos(wmi: &Wmi, mapa: u16, tecla: u8) -> Result<u16, Fallo> {
        let [bajo, alto] = mapa.to_le_bytes();
        let r = bytes(wmi.llamar(WMID_3, 0, 2, &[1, tecla, bajo, alto])?)?;
        match (r.first(), r.get(1), le16(&r, 2)) {
            (Some(0), Some(0), Some(estado)) => Ok(estado),
            _ => Err(Fallo::nuevo(Causa::Rechazado, "el firmware no dijo el estado de las radios")),
        }
    }

    pub fn leer(&self, wmi: &Wmi, i: u8) -> Result<bool, Fallo> {
        let r = RADIOS.get(usize::from(i)).ok_or_else(|| fuera("radio"))?;
        Ok(match &self.forma {
            Forma::Tercera { mapa, tecla } => Self::dispositivos(wmi, *mapa, *tecla)? & r.tercera != 0,
            Forma::Segunda => {
                let v = wmi.llamar(WMID, 0, r.segunda.0, &0u32.to_le_bytes())?;
                let n = match marcas::entero(&v) {
                    Ok(n) => n as u32,
                    Err(_) => le32(&bytes(v)?, 0).ok_or_else(|| Fallo::protocolo("respuesta corta"))?,
                };
                n & 0xff != 0
            }
            Forma::Primera(ec) => {
                let (_, bit) = r.primera.ok_or_else(|| fuera("radio"))?;
                ec.leer(AMW0_ESTADO)? & (1 << bit) != 0
            }
        })
    }

    pub fn fijar(&self, wmi: &Wmi, i: u8, si: bool) -> Result<(), Fallo> {
        let r = RADIOS.get(usize::from(i)).ok_or_else(|| fuera("radio"))?;
        match &self.forma {
            Forma::Tercera { mapa, tecla } => {
                let actual = Self::dispositivos(wmi, *mapa, *tecla)?;
                let nuevo = if si { actual | r.tercera } else { actual & !r.tercera };
                let [bajo, alto] = nuevo.to_le_bytes();
                let resp = bytes(wmi.llamar(WMID_3, 0, 1, &[2, *tecla, bajo, alto, 0])?)?;
                if resp.first() != Some(&0) || resp.get(1) != Some(&0) {
                    return Err(Fallo::nuevo(Causa::Rechazado, "el firmware rechazó cambiar la radio"));
                }
            }
            Forma::Segunda => {
                wmi.llamar(WMID, 0, r.segunda.1, &u32::from(si).to_le_bytes())?;
            }
            Forma::Primera(_) => {
                let (selector, _) = r.primera.ok_or_else(|| fuera("radio"))?;
                amw0(wmi, (u32::from(si) << 8) | selector)?;
            }
        }
        Ok(())
    }
}

/// Una orden de escribir de `AMW0`: contesta su primera palabra.
fn amw0(wmi: &Wmi, b: u32) -> Result<u32, Fallo> {
    let entrada = marcas::palabras(&[AMW0_ESCRIBIR, b, 0, 0]);
    let r = bytes(wmi.llamar(AMW0, 0, AMW0_METODO, &entrada)?)?;
    le32(&r, 0).ok_or_else(|| Fallo::protocolo("respuesta de AMW0 corta"))
}
