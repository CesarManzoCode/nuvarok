//! El microcódigo y los valores iniciales de cada núcleo 802.11, de una de dos
//! fuentes:
//!
//! * `brcm/bcm43xx-0.fw` con su índice `bcm43xx_hdr-0.fw` (vienen con
//!   linux-firmware): núcleos 17 y 23 con capa N y 24 con capa LCN.
//! * `b43/*.fw` (se sacan del controlador de Broadcom con `b43-fwcutter`):
//!   los demás. Cabecera de 8 bytes y detrás el microcódigo o la lista.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Fallo, Firmware};

/// Lo que se carga en el núcleo 802.11 de una tarjeta.
pub struct Imagenes {
    pub micro: Vec<u8>,
    /// Las palabras del microcódigo van en orden del equipo (las de `brcm/`) y
    /// no de red (las de b43).
    pub micro_al_reves: bool,
    /// El del motor de cifrado; solo hasta la revisión 10 del núcleo.
    pub pcm: Option<Vec<u8>>,
    /// Registros, valor y si es de 32 bits.
    pub iniciales: Vec<(u16, u32, bool)>,
    pub de_banda: Vec<(u16, u32, bool)>,
    pub nombres: Vec<String>,
}

pub const TIPO_G: u16 = 2;
pub const TIPO_N: u16 = 4;
pub const TIPO_LP: u16 = 5;
pub const TIPO_HT: u16 = 7;
pub const TIPO_LCN: u16 = 8;

const BCM_DATOS: &str = "brcm/bcm43xx-0.fw";
const BCM_INDICE: &str = "brcm/bcm43xx_hdr-0.fw";

/// Los números de cada pieza dentro de `bcm43xx-0.fw`.
mod pieza {
    pub const LCN_BANDA: u32 = 1;
    pub const LCN_INICIALES: u32 = 2;
    pub const N_BANDA: u32 = 8;
    pub const N_INICIALES: u32 = 9;
    pub const N_MICRO: u32 = 10;
    pub const N_MICRO_LARGO: u32 = 11;
    pub const LCN_MICRO: u32 = 12;
    pub const LCN_MICRO_LARGO: u32 = 13;
}

/// Si el archivo de linux-firmware sirve para este núcleo y esta capa.
fn de_broadcom_sirve(rev: u8, tipo: u16) -> bool {
    matches!((rev, tipo), (17 | 23, TIPO_N) | (24, TIPO_LCN))
}

struct Nombres {
    micro: String,
    pcm: Option<&'static str>,
    iniciales: String,
    de_banda: String,
}

/// Los archivos de b43 para un núcleo de revisión `rev` con capa `tipo`.
fn nombres(rev: u8, tipo: u16) -> Result<Nombres, Fallo> {
    let no = || {
        Fallo::no_soportado(&format!(
            "el núcleo 802.11 de revisión {rev} con capa física de tipo {tipo}: no hay microcódigo para él"
        ))
    };
    let (micro, pcm) = match (rev, tipo) {
        (5..=10, _) => ("ucode5".into(), Some("pcm5")),
        (11 | 12, _) => ("ucode11".into(), None),
        (13..=15, _) => (format!("ucode{rev}"), None),
        (16..=19 | 23, TIPO_N) => ("ucode16_mimo".into(), None),
        (16..=19, TIPO_LP) => ("ucode16_lp".into(), None),
        (24, TIPO_LCN) => ("ucode24_lcn".into(), None),
        (29, TIPO_HT) => ("ucode29_mimo".into(), None),
        _ => return Err(no()),
    };
    let (prefijo, numero) = match (rev, tipo) {
        (5..=10, TIPO_G) => ("b0g0", 5),
        (13, TIPO_G) => ("b0g0", 13),
        (11 | 12, TIPO_N) => ("n0", 11),
        (16..=18 | 23, TIPO_N) => ("n0", 16),
        (13..=15, TIPO_LP) => ("lp0", rev),
        (16..=18, TIPO_LP) => ("lp0", 16),
        (24, TIPO_LCN) => ("lcn0", 24),
        (29, TIPO_HT) => ("ht0", 29),
        _ => return Err(no()),
    };
    Ok(Nombres {
        micro,
        pcm,
        iniciales: format!("{prefijo}initvals{numero}"),
        de_banda: format!("{prefijo}bsinitvals{numero}"),
    })
}

impl Imagenes {
    pub fn leer(firmware: &Firmware, rev: u8, tipo: u16) -> Result<Imagenes, Fallo> {
        if !de_broadcom_sirve(rev, tipo) {
            return de_b43(firmware, rev, tipo);
        }
        let falta_broadcom = match (firmware.leer(BCM_DATOS), firmware.leer(BCM_INDICE)) {
            (Ok(datos), Ok(indice)) => return de_broadcom(&datos, &indice, tipo),
            (Err(e), _) | (_, Err(e)) => e,
        };
        de_b43(firmware, rev, tipo)
            .map_err(|_| falta_broadcom.en(&format!("falta el firmware {BCM_DATOS} y {BCM_INDICE} (de linux-firmware)")))
    }
}

/// El índice: registros de 12 bytes (dónde, cuánto y cuál), en orden del
/// equipo.
fn de_broadcom(datos: &[u8], indice: &[u8], tipo: u16) -> Result<Imagenes, Fallo> {
    let mal = |que: &str| Fallo::protocolo(format!("{BCM_DATOS}: {que}"));
    let palabra = |d: &[u8], en: usize| d.get(en..en + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let buscar = |cual: u32| -> Result<&[u8], Fallo> {
        for registro in indice.chunks_exact(12) {
            if palabra(registro, 8) == Some(cual) {
                let desde = palabra(registro, 0).unwrap_or(u32::MAX) as usize;
                let largo = palabra(registro, 4).unwrap_or(u32::MAX) as usize;
                return desde
                    .checked_add(largo)
                    .and_then(|hasta| datos.get(desde..hasta))
                    .ok_or_else(|| mal("el índice señala fuera del archivo"));
            }
        }
        Err(mal(&format!("no trae la pieza {cual}")))
    };
    let tabla = |cual: u32| -> Result<Vec<(u16, u32, bool)>, Fallo> {
        let mut lista = Vec::new();
        for r in buscar(cual)?.chunks_exact(8) {
            let registro = u16::from_le_bytes([r[0], r[1]]);
            if registro == 0xFFFF {
                return Ok(lista);
            }
            let ancho = u16::from_le_bytes([r[2], r[3]]);
            let valor = palabra(r, 4).unwrap_or(0);
            if registro >= 0x1000 || !matches!(ancho, 2 | 4) || registro % ancho != 0 {
                return Err(mal(&format!("la pieza {cual} escribe {ancho} bytes en el registro {registro:#x}")));
            }
            lista.push((registro, valor, ancho == 4));
        }
        Err(mal(&format!("la pieza {cual} no termina")))
    };
    let (micro, largo, iniciales, de_banda) = if tipo == TIPO_LCN {
        (pieza::LCN_MICRO, pieza::LCN_MICRO_LARGO, pieza::LCN_INICIALES, pieza::LCN_BANDA)
    } else {
        (pieza::N_MICRO, pieza::N_MICRO_LARGO, pieza::N_INICIALES, pieza::N_BANDA)
    };
    let largo = palabra(buscar(largo)?, 0).ok_or_else(|| mal("falta el largo del microcódigo"))? as usize;
    let micro = buscar(micro)?.get(..largo).ok_or_else(|| mal("el microcódigo está cortado"))?;
    Ok(Imagenes {
        micro: micro.to_vec(),
        micro_al_reves: true,
        pcm: None,
        iniciales: tabla(iniciales)?,
        de_banda: tabla(de_banda)?,
        nombres: Vec::from([BCM_DATOS.into(), BCM_INDICE.into()]),
    })
}

fn de_b43(firmware: &Firmware, rev: u8, tipo: u16) -> Result<Imagenes, Fallo> {
    let Nombres { micro, pcm, iniciales, de_banda } = nombres(rev, tipo)?;
    let mut pedidos: Vec<&str> = Vec::from([&micro[..], &iniciales[..], &de_banda[..]]);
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
        micro: leer(&micro, b'u')?.0,
        micro_al_reves: false,
        pcm: match pcm {
            Some(n) => Some(leer(n, b'p')?.0),
            None => None,
        },
        iniciales: tabla(&iniciales)?,
        de_banda: tabla(&de_banda)?,
        nombres: pedidos.iter().map(|n| ruta(n)).collect(),
    })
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
