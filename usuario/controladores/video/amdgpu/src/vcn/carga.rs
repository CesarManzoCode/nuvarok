//! El microcódigo del video lo carga el PSP: en estos chips su procesador no
//! ejecuta uno que no haya pasado por él. El archivo trae la cabecera común de
//! AMD y detrás el código, que es lo que se le entrega al PSP.

use alloc::format;

use crate::motor::motores::Motores;
use crate::interfaz::{Falla, R};

/// Si el PSP ya sabe cargarlo. Mientras no, el módulo no anuncia las normas
/// que lo necesitan.
pub fn psp_disponible(_motores: Option<&Motores>) -> bool {
    false
}

/// De qué procesador es un microcódigo: el PSP los carga como tipos distintos.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pieza {
    Vcn,
    Uvd,
    Vce,
}

/// El PSP copia un microcódigo del video a su memoria protegida y dice en qué
/// dirección de la gráfica quedó. Es el único punto de contacto con él: hoy el
/// módulo no le sabe pedir esta carga.
pub fn psp_cargar_video(_motores: Option<&Motores>, _pieza: Pieza, _imagen: &[u8]) -> R<u64> {
    Err(Falla::nueva("el PSP todavía no carga el microcódigo del video"))
}

/// La versión que declara el archivo en su cabecera.
pub fn version(nombre: &str, archivo: &[u8]) -> R<u32> {
    let b = archivo.get(16..20).ok_or_else(|| Falla::nueva(format!("video: «{nombre}» está cortado")))?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// El código dentro del archivo de microcódigo.
pub fn codigo<'a>(nombre: &str, archivo: &'a [u8]) -> R<&'a [u8]> {
    let palabra = |desde: usize| -> R<usize> {
        let b = archivo.get(desde..desde + 4).ok_or_else(|| Falla::nueva(format!("video: «{nombre}» está cortado")))?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let (largo, desde) = (palabra(20)?, palabra(24)?);
    desde
        .checked_add(largo)
        .and_then(|fin| archivo.get(desde..fin))
        .filter(|c| !c.is_empty())
        .ok_or_else(|| Falla::nueva(format!("video: el código de «{nombre}» ({desde:#x}, +{largo:#x}) no cabe en el archivo")))
}
