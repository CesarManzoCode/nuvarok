//! Los archivos que pide cada tarjeta de fase G, sacados del controlador de
//! Broadcom (no vienen con linux-firmware), y cómo se leen: una cabecera de 8
//! bytes y detrás el microcódigo o la lista de valores iniciales.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Fallo, Firmware};

/// Lo que se carga en el núcleo 802.11 de una tarjeta.
pub struct Imagenes {
    pub micro: Vec<u8>,
    /// El del motor de cifrado; solo hasta la revisión 10 del núcleo.
    pub pcm: Option<Vec<u8>>,
    /// Registros, valor y si es de 32 bits.
    pub iniciales: Vec<(u16, u32, bool)>,
    pub de_banda: Vec<(u16, u32, bool)>,
    pub nombres: Vec<String>,
}

/// Los archivos para un núcleo de revisión `rev` con capa física G.
fn nombres(rev: u8) -> Result<(&'static str, Option<&'static str>, &'static str, &'static str), Fallo> {
    Ok(match rev {
        5..=10 => ("ucode5", Some("pcm5"), "b0g0initvals5", "b0g0bsinitvals5"),
        13 => ("ucode13", None, "b0g0initvals13", "b0g0bsinitvals13"),
        _ => {
            return Err(Fallo::no_soportado(&format!(
                "el núcleo 802.11 de revisión {rev} con capa física G: no hay microcódigo para él"
            )));
        }
    })
}

impl Imagenes {
    pub fn leer(firmware: &Firmware, rev: u8) -> Result<Imagenes, Fallo> {
        let (micro, pcm, iniciales, de_banda) = nombres(rev)?;
        let mut pedidos = Vec::from([micro, iniciales, de_banda]);
        pedidos.extend(pcm);
        let ruta = |n: &str| format!("b43/{n}.fw");
        let faltan: Vec<String> = pedidos.iter().map(|n| ruta(n)).filter(|r| firmware.leer(r).is_err()).collect();
        if !faltan.is_empty() {
            return Err(Fallo::ausente(&format!(
                "falta el firmware {} (se saca del controlador de Broadcom con b43-fwcutter)",
                faltan.join(", ")
            )));
        }
        let leer = |n: &str, clase: u8| -> Result<(Vec<u8>, u32), Fallo> {
            let nombre = ruta(n);
            let mut datos = firmware.leer(&nombre)?;
            let mal = || Fallo::protocolo(format!("{nombre}: no tiene la forma de un firmware de b43"));
            let &[t, version, _, _, a, b, c, d] = datos.get(..8).ok_or_else(mal)? else { return Err(mal()) };
            let largo = u32::from_be_bytes([a, b, c, d]);
            // En el microcódigo el largo es en bytes; en las tablas, de registros.
            let bien = t == clase && if clase == b'i' { version == 1 } else { largo as usize == datos.len() - 8 };
            if !bien {
                return Err(mal());
            }
            datos.drain(..8);
            Ok((datos, largo))
        };
        let tabla = |n: &str| -> Result<Vec<(u16, u32, bool)>, Fallo> {
            let (datos, cuantos) = leer(n, b'i')?;
            registros(&datos, cuantos).map_err(|f| f.en(&ruta(n)))
        };
        Ok(Imagenes {
            micro: leer(micro, b'u')?.0,
            pcm: match pcm {
                Some(n) => Some(leer(n, b'p')?.0),
                None => None,
            },
            iniciales: tabla(iniciales)?,
            de_banda: tabla(de_banda)?,
            nombres: pedidos.iter().map(|n| ruta(n)).collect(),
        })
    }
}

/// Cada registro: 2 bytes (el bit alto dice que el valor es de 32 bits; el
/// resto, el registro) y el valor, en orden de red.
fn registros(mut d: &[u8], cuantos: u32) -> Result<Vec<(u16, u32, bool)>, Fallo> {
    let mal = || Fallo::protocolo("los valores iniciales están cortados o fuera de rango");
    let mut lista = Vec::new();
    for _ in 0..cuantos {
        let (cabeza, resto) = d.split_at_checked(2).ok_or_else(mal)?;
        let marca = u16::from_be_bytes([cabeza[0], cabeza[1]]);
        let (ancho32, registro) = (marca & 0x8000 != 0, marca & 0x7FFF);
        if registro >= 0x1000 || registro & (if ancho32 { 3 } else { 1 }) != 0 {
            return Err(mal());
        }
        let (valor, resto) = resto.split_at_checked(if ancho32 { 4 } else { 2 }).ok_or_else(mal)?;
        let v = valor.iter().fold(0u32, |v, &b| v << 8 | u32::from(b));
        lista.push((registro, v, ancho32));
        d = resto;
    }
    if !d.is_empty() {
        return Err(mal());
    }
    Ok(lista)
}

/// La forma de las cabeceras de envío y recepción, que cambia con la versión
/// del microcódigo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formato {
    V351,
    V410,
    V598,
}

impl Formato {
    pub fn de(revision: u16) -> Result<Formato, Fallo> {
        match revision {
            // Antes de la 351 la tabla de claves se arma de otro modo.
            0..351 => Err(Fallo::no_soportado(&format!(
                "el microcódigo de versión {revision}: se necesita uno de la versión 351 o posterior"
            ))),
            351..410 => Ok(Formato::V351),
            410..598 => Ok(Formato::V410),
            _ => Ok(Formato::V598),
        }
    }

    /// Bytes de la cabecera de envío.
    pub fn cabecera_envio(self) -> usize {
        match self {
            Formato::V351 => 106,
            Formato::V410 => 110,
            Formato::V598 => 118,
        }
    }

    /// Dónde empieza la trama en un búfer de recepción.
    pub fn inicio_recepcion(self) -> usize {
        match self {
            Formato::V598 => 38,
            _ => 30,
        }
    }

    /// Bytes de la cabecera que se lee por PIO.
    pub fn cabecera_recepcion(self) -> usize {
        match self {
            Formato::V598 => 24,
            _ => 20,
        }
    }
}
