//! Los estados de la tabla PowerPlay de Southern Islands tal como los quiere
//! el SMC: cada nivel con su reloj de motor y de memoria y sus voltajes
//! (`ATOM_PPLIB_SI_CLOCK_INFO`).

use alloc::format;
use alloc::vec::Vec;

use atom::{Atom, Imagen};
use controlador::Fallo;

const POWERPLAY_INFO: usize = 15;
/// Clases de un estado (`usClassification`).
const CLASE_UI: u16 = 0x0007;
const CLASE_RENDIMIENTO: u16 = 5;
const CLASE_ACPI: u16 = 0x1000;
/// Arranque, térmico, forzado, plantilla de acelerado, video y ACPI.
const CLASE_APARTE: u16 = 0x0008 | 0x0010 | 0x0080 | 0x0200 | 0x0400 | 0x1000;
/// Cuántos niveles de un estado caben dos veces en las tablas del SMC.
pub const NIVELES: usize = 5;

/// Un nivel de un estado; los relojes en decenas de kHz.
#[derive(Clone, Copy, Debug)]
pub struct Nivel {
    pub motor: u32,
    pub memoria: u32,
    pub vddc: u16,
    pub vddci: u16,
}

pub struct Estados {
    /// Los niveles del estado de máximo rendimiento, de menor a mayor.
    pub trabajo: Vec<Nivel>,
    /// El nivel del estado ACPI, si la tabla lo trae.
    pub acpi: Option<Nivel>,
}

fn corta(e: atom::Falla) -> Fallo {
    Fallo::protocolo(format!("PowerPlay: {}", e.texto))
}

pub fn leer(atom: &Atom) -> Result<Estados, Fallo> {
    let t = atom.tabla_datos(POWERPLAY_INFO).map_err(corta)?;
    if t.formato < 6 {
        return Err(Fallo::no_soportado(&format!("PowerPlay en el formato {}", t.formato)));
    }
    let i = Imagen(t.bytes);
    let u8 = |en: usize| i.u8(en).map_err(corta);
    let u16 = |en: usize| i.u16(en).map_err(corta);
    let u24 = |en: usize| -> Result<u32, Fallo> { Ok(u32::from(u16(en)?) | u32::from(u8(en + 2)?) << 16) };

    let en_estados = usize::from(u16(9)?);
    let en_relojes = usize::from(u16(11)?);
    let en_clases = usize::from(u16(13)?);
    let relojes = usize::from(u8(en_relojes)?);
    let largo_de_reloj = usize::from(u8(en_relojes + 1)?);
    let clases = usize::from(u8(en_clases)?);
    let largo_de_clase = usize::from(u8(en_clases + 1)?);
    if largo_de_reloj < 10 {
        return Err(Fallo::protocolo(format!("PowerPlay: relojes de {largo_de_reloj} bytes")));
    }

    let mut estados = Estados { trabajo: Vec::new(), acpi: None };
    let mut en = en_estados + 1;
    for _ in 0..u8(en_estados)?.min(64) {
        let n = usize::from(u8(en)?);
        let clase = usize::from(u8(en + 1)?);
        if clase >= clases {
            return Err(Fallo::protocolo("PowerPlay: un estado sin clase"));
        }
        let clase = u16(en_clases + 2 + clase * largo_de_clase)?;
        let rendimiento = clase & CLASE_APARTE == 0 && clase & CLASE_UI == CLASE_RENDIMIENTO;
        if (rendimiento && estados.trabajo.is_empty()) || (clase & CLASE_ACPI != 0 && estados.acpi.is_none()) {
            let mut niveles = Vec::new();
            for k in 0..n.min(NIVELES) {
                let cual = usize::from(u8(en + 2 + k)?);
                if cual >= relojes {
                    return Err(Fallo::protocolo(format!("PowerPlay: un estado pide el reloj {cual} de {relojes}")));
                }
                let r = en_relojes + 2 + cual * largo_de_reloj;
                niveles.push(Nivel { motor: u24(r)?, memoria: u24(r + 3)?, vddc: u16(r + 6)?, vddci: u16(r + 8)? });
            }
            if rendimiento {
                estados.trabajo = niveles;
            } else {
                estados.acpi = niveles.first().copied();
            }
        }
        en += 2 + n;
    }
    let creible = |n: &Nivel| (1_000..=300_000).contains(&n.motor) && (1_000..=300_000).contains(&n.memoria);
    if estados.trabajo.is_empty() || !estados.trabajo.iter().all(creible) {
        return Err(Fallo::protocolo("PowerPlay: sin un estado de rendimiento con relojes creíbles"));
    }
    Ok(estados)
}
