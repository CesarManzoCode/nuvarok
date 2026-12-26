//! Lo que cuelga de un SMBus del chipset y el ACPI no nombra: las memorias SPD de
//! los módulos de RAM. Es lo único que se busca, porque es lo único que está
//! siempre en el mismo lugar y se reconoce leyendo: en los demás buses, leer una
//! dirección al azar puede cambiar algo en un aparato que no se conoce.

use alloc::vec::Vec;

use controlador::buses::i2c::{BusI2c, Tramo};
use controlador::remoto::Compuerta;
use controlador::{Causa, Fallo};

/// Las de los SPD, una por ranura.
const DIRECCIONES: core::ops::RangeInclusive<u16> = 0x50..=0x57;
const VELOCIDAD: u32 = 100_000;
const PLAZO_MS: u32 = 200;
/// El byte 2 de un SPD: el tipo de memoria.
const TIPO: u8 = 2;
const DDR3: u8 = 0x0b;
const DDR4: u8 = 0x0c;
/// Los dos primeros registros del concentrador SPD5118 (DDR5).
const SPD5118: [u8; 2] = [0x51, 0x18];

/// Lee un byte con su orden: en un SMBus es una lectura, no modifica nada.
fn leer(bus: &dyn BusI2c, compuerta: &Compuerta, direccion: u16, registro: u8) -> Result<u8, Fallo> {
    compuerta.pasar()?;
    let mut b = [0u8];
    bus.transferir(direccion, false, VELOCIDAD, &mut [Tramo::Escribir(&[registro]), Tramo::Leer(&mut b)], PLAZO_MS)?;
    Ok(b[0])
}

/// Las que contestan, con los nombres para el catálogo del más al menos específico.
/// Se detiene en el primer fallo que no sea «nadie contestó».
pub(crate) fn memorias(bus: &dyn BusI2c, compuerta: &Compuerta) -> (Vec<(u16, &'static [&'static str])>, Option<Fallo>) {
    let mut halladas: Vec<(u16, &'static [&'static str])> = Vec::new();
    for direccion in DIRECCIONES {
        let primeros = leer(bus, compuerta, direccion, 0).and_then(|a| Ok([a, leer(bus, compuerta, direccion, 1)?]));
        let nombres: &'static [&'static str] = match primeros {
            Ok(SPD5118) => &["spd5118"],
            Ok(_) => match leer(bus, compuerta, direccion, TIPO) {
                Ok(DDR4) => &["ee1004", "spd"],
                Ok(DDR3) => &["spd-ddr3", "spd"],
                Ok(_) => &["spd"],
                Err(f) => return (halladas, Some(f)),
            },
            Err(f) if f.causa == Causa::Rechazado => continue,
            Err(f) => return (halladas, Some(f)),
        };
        halladas.push((direccion, nombres));
    }
    (halladas, None)
}
