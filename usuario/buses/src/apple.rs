//! Los aparatos SPI de los Mac: cuelgan del controlador en el árbol del ACPI,
//! pero su `_CRS` no los nombra; la conexión está en las propiedades que da el
//! `_DSM` de Apple (una lista de nombre y valor seguidos).

use alloc::format;

use controlador::buses::acpi::{AparatoAcpi, Valor};
use biblioteca as nv;
use controlador::{Causa, Fallo};
use nv::acpi::recursos::BusSerie;
use nv::acpi::uuid;

const PROPIEDADES: &str = "a0b5b7c6-1318-441c-b0c9-fe695eaf949b";
/// La versión que dice la función 0 cuando las propiedades vienen así.
const VERSION: u8 = 3;

/// Un valor de 8 bytes (o menos) como número.
fn numero(v: &Valor) -> Option<u64> {
    match v {
        Valor::Entero(n) => Some(*n),
        Valor::Bytes(b) if b.len() <= 8 => Some(b.iter().rev().fold(0, |a, &x| a << 8 | u64::from(x))),
        _ => None,
    }
}

/// La conexión SPI de ese aparato. `None` si no es uno de estos.
pub(crate) fn conexion(aparato: &dyn AparatoAcpi) -> Result<Option<BusSerie>, Fallo> {
    if !aparato.tiene("_DSM") {
        return Ok(None);
    }
    let Some(guid) = uuid(PROPIEDADES) else { return Ok(None) };
    // Un `_DSM` de otra cosa contesta un búfer en cero o nada.
    let Ok(Valor::Bytes(version)) = aparato.dsm(guid, 1, 0, Valor::Paquete(alloc::vec::Vec::new())) else { return Ok(None) };
    if version.first() != Some(&VERSION) {
        return Ok(None);
    }
    let Valor::Paquete(lista) = aparato.dsm(guid, 1, 1, Valor::Paquete(alloc::vec::Vec::new()))? else { return Ok(None) };
    let buscar = |nombre: &str| {
        lista.chunks_exact(2).find(|p| matches!(&p[0], Valor::Texto(t) if t == nombre)).and_then(|p| numero(&p[1]))
    };
    // El periodo del reloj, en ns: sin él no es un aparato SPI.
    let Some(periodo) = buscar("spiSclkPeriod").filter(|p| *p != 0) else { return Ok(None) };
    let velocidad = 1_000_000_000 / periodo;
    if buscar("spiBitOrder") == Some(0) {
        return Err(Fallo::nuevo(Causa::NoSoportado, format!("{} manda primero el bit bajo por SPI", aparato.ruta())));
    }
    Ok(Some(BusSerie::Spi {
        tres_hilos: false,
        seleccion_alta: false,
        velocidad_hz: u32::try_from(velocidad).unwrap_or(u32::MAX),
        bits: buscar("spiWordSize").and_then(|b| u8::try_from(b).ok()).filter(|b| *b != 0).unwrap_or(8),
        fase_segunda: buscar("spiSPH").is_some_and(|v| v != 0),
        polaridad_alta: buscar("spiSPO").is_some_and(|v| v != 0),
        seleccion: 0,
    }))
}
