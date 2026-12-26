//! La bajada de un `.sfi` al cargador: la cabecera con su firma, después las
//! órdenes HCI que lleva dentro, y el arranque de lo cargado.

use alloc::format;
use alloc::vec::Vec;

use bluetooth_transporte::{Enlace, esperar_paquete, mandar};
use controlador::Fallo;
use controlador::espera::pausa_ms;
use controlador::familias::bluetooth::TipoHci;

/// La orden que baja un trozo al cargador.
pub const ENVIO_SEGURO: u16 = 0xfc09;
const REINICIO_INTEL: u16 = 0xfc01;
/// La orden del archivo que dice su dirección de arranque y su versión.
const MARCA_DE_ARRANQUE: u16 = 0xfc0e;
const TROZO: usize = 252;

/// Sucesos de fabricante del cargador.
const RESULTADO: u8 = 0x06;
const ARRANQUE: u8 = 0x02;

/// Versiones de la cabecera.
const RSA: u32 = 0x0001_0000;
const ECDSA: u32 = 0x0002_0000;
const HIBRIDA: u32 = 0x0006_9700;
/// Dónde empieza la parte ECDSA tras la RSA.
const CABECERA_RSA: usize = 644;
const CABECERA_DOBLE: usize = 964;
const CABECERA_HIBRIDA: usize = 2116;

struct Bajada {
    /// El resultado que mandó el cargador, si ya llegó.
    resultado: Option<u8>,
}

impl Bajada {
    fn trozo<E: Enlace>(&mut self, e: &mut E, clase: u8, datos: &[u8]) -> Result<(), Fallo> {
        for parte in datos.chunks(TROZO) {
            let mut p = Vec::with_capacity(parte.len() + 1);
            p.push(clase);
            p.extend_from_slice(parte);
            mandar(e, ENVIO_SEGURO, &p)?;
            let resultado = &mut self.resultado;
            let estado = esperar_paquete(e, "que el cargador acepte un trozo", 5000, |q| {
                if q.tipo != TipoHci::Evento {
                    return None;
                }
                match q.datos.as_slice() {
                    [0x0e, _, _, 0x09, 0xfc, s, ..] | [0x0f, _, s, _, 0x09, 0xfc, ..] => Some(*s),
                    // Puede adelantarse a la respuesta del último trozo.
                    [0xff, _, RESULTADO, r, ..] => {
                        *resultado = Some(*r);
                        None
                    }
                    _ => None,
                }
            })?;
            if estado != 0 {
                return Err(Fallo::protocolo(format!("el cargador rechazó un trozo de clase {clase}: {estado:#04x}")));
            }
        }
        Ok(())
    }
}

fn le32(d: &[u8], en: usize) -> Option<u32> {
    let b = d.get(en..en.checked_add(4)?)?;
    Some(u32::from_le_bytes([*b.first()?, *b.get(1)?, *b.get(2)?, *b.get(3)?]))
}

fn parte(d: &[u8], desde: usize, largo: usize) -> Result<&[u8], Fallo> {
    d.get(desde..desde.saturating_add(largo)).ok_or_else(|| Fallo::protocolo("el firmware es más corto que su cabecera"))
}

/// La dirección de arranque y la versión (número, semana y año) que trae.
pub fn marca(datos: &[u8]) -> Option<(u32, [u8; 3])> {
    // Las órdenes empiezan tras las cabeceras, que son de largo distinto.
    let mut en = if le32(datos, 8) == Some(HIBRIDA) {
        CABECERA_HIBRIDA
    } else if datos.get(CABECERA_RSA) == Some(&0x06) && le32(datos, CABECERA_RSA + 8) == Some(ECDSA) {
        CABECERA_DOBLE
    } else {
        CABECERA_RSA
    };
    while let Some(&[c0, c1, largo]) = datos.get(en..en + 3) {
        let parametros = datos.get(en + 3..en + 3 + usize::from(largo))?;
        if u16::from_le_bytes([c0, c1]) == MARCA_DE_ARRANQUE {
            let version = parametros.get(4..7)?;
            return Some((le32(parametros, 0)?, [*version.first()?, *version.get(1)?, *version.get(2)?]));
        }
        en += 3 + usize::from(largo);
    }
    None
}

/// Las cabeceras según la familia y la firma que pida; devuelve dónde empiezan
/// las órdenes.
fn cabeceras<E: Enlace>(
    b: &mut Bajada,
    e: &mut E,
    datos: &[u8],
    variante: u8,
    firma: u8,
) -> Result<usize, Fallo> {
    let version = le32(datos, 8).unwrap_or(0);
    let doble = variante >= 0x17
        && version == RSA
        && datos.get(CABECERA_RSA) == Some(&0x06)
        && le32(datos, CABECERA_RSA + 8) == Some(ECDSA);
    if variante >= 0x20 && version == HIBRIDA {
        // Cabecera, clave y firma ECDSA, y clave y firma LMS.
        for (clase, desde, largo) in [(0, 0, 128), (3, 128, 96), (2, 224, 96), (5, 320, 52), (4, 372, 1744)] {
            b.trozo(e, clase, parte(datos, desde, largo)?)?;
        }
        return Ok(CABECERA_HIBRIDA);
    }
    if version != RSA || (variante <= 0x14 && firma != 0) || (variante >= 0x17 && !doble) {
        return Err(Fallo::protocolo(format!(
            "cabecera {version:#010x} que no corresponde a la variante {variante:#04x} con firma {firma}"
        )));
    }
    match firma {
        0 => {
            for (clase, desde, largo) in [(0, 0, 128), (3, 128, 256), (2, 388, 256)] {
                b.trozo(e, clase, parte(datos, desde, largo)?)?;
            }
        }
        1 => {
            for (clase, desde, largo) in [(0, 644, 128), (3, 772, 96), (2, 868, 96)] {
                b.trozo(e, clase, parte(datos, desde, largo)?)?;
            }
        }
        _ => return Err(Fallo::no_soportado(&format!("el tipo de arranque seguro {firma}"))),
    }
    Ok(if doble { CABECERA_DOBLE } else { CABECERA_RSA })
}

/// Baja el firmware y espera a que el cargador lo dé por bueno.
pub fn bajar<E: Enlace>(e: &mut E, datos: &[u8], variante: u8, firma: u8) -> Result<(), Fallo> {
    let mut b = Bajada { resultado: None };
    let inicio = cabeceras(&mut b, e, datos, variante, firma).map_err(|f| f.en("mandar la cabecera firmada"))?;
    let mut resto =
        datos.get(inicio..).filter(|r| !r.is_empty()).ok_or_else(|| Fallo::protocolo("firmware sin contenido"))?;
    // Órdenes enteras, agrupadas hasta sumar un múltiplo de 4.
    let mut largo = 0;
    while !resto.is_empty() {
        let Some(&n) = resto.get(largo + 2) else {
            return Err(Fallo::protocolo("el firmware termina a mitad de una orden"));
        };
        largo += 3 + usize::from(n);
        let Some(grupo) = resto.get(..largo) else {
            return Err(Fallo::protocolo("el firmware termina a mitad de una orden"));
        };
        if largo % 4 == 0 {
            b.trozo(e, 1, grupo).map_err(|f| f.en("mandar el firmware"))?;
            resto = resto.get(largo..).unwrap_or_default();
            largo = 0;
        }
    }
    let resultado = match b.resultado {
        Some(r) => r,
        None => esperar_paquete(e, "el resultado de la bajada", 5000, |q| match q.datos.as_slice() {
            [0xff, _, RESULTADO, r, ..] if q.tipo == TipoHci::Evento => Some(*r),
            _ => None,
        })?,
    };
    if resultado != 0 {
        return Err(Fallo::protocolo(format!("el cargador rechazó el firmware: resultado {resultado:#04x}")));
    }
    Ok(())
}

/// Arranca lo cargado en `direccion` y espera su suceso de arranque.
pub fn arrancar<E: Enlace>(e: &mut E, direccion: u32) -> Result<(), Fallo> {
    let mut p = [0u8, 1, 0, 1, 0, 0, 0, 0];
    p[4..].copy_from_slice(&direccion.to_le_bytes());
    mandar(e, REINICIO_INTEL, &p)?;
    esperar_paquete(e, "que arranque el firmware", 5000, |q| {
        matches!(q.datos.as_slice(), [0xff, _, ARRANQUE, ..] if q.tipo == TipoHci::Evento).then_some(())
    })
}

/// Vuelve al cargador; por USB el aparato se presenta de nuevo.
pub fn al_cargador<E: Enlace>(e: &mut E) -> Result<(), Fallo> {
    mandar(e, REINICIO_INTEL, &[1, 1, 1, 0, 0, 0, 0, 0])?;
    pausa_ms(150);
    Ok(())
}
