//! Lo que cuelga de un SMBus del chipset y el ACPI no nombra: las memorias SPD de
//! los módulos de RAM, sus sensores de temperatura y los controladores de luces
//! ENE. Es lo único que se busca, en sus direcciones y solo leyendo: en lo demás,
//! leer una dirección al azar puede cambiar algo en un aparato que no se conoce.
//! No se toca una dirección que un aparato del ACPI reclama.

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
pub(crate) fn memorias(bus: &dyn BusI2c, compuerta: &Compuerta, ocupadas: &[u16]) -> (Vec<(u16, &'static [&'static str])>, Option<Fallo>) {
    let mut halladas: Vec<(u16, &'static [&'static str])> = Vec::new();
    for direccion in DIRECCIONES.filter(|d| !ocupadas.contains(d)) {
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

/// Los sensores JC-42.4 de los módulos de memoria: 0x18 más la ranura. Solo se
/// miran las ranuras donde hay un SPD DDR3 o DDR4, y solo se lee.
pub(crate) fn sensores(bus: &dyn BusI2c, compuerta: &Compuerta, memorias: &[(u16, &'static [&'static str])], ocupadas: &[u16]) -> Vec<u16> {
    let con_sensor = memorias.iter().filter(|(_, n)| n.first().is_some_and(|n| *n == "ee1004" || *n == "spd-ddr3"));
    con_sensor
        .map(|(d, _)| d - 0x50 + 0x18)
        .filter(|d| !ocupadas.contains(d))
        .filter(|&d| {
            // Capacidad y configuración: los bits altos reservados van en cero.
            let palabra = |registro: u8| -> Option<u16> {
                compuerta.pasar().ok()?;
                let mut b = [0u8; 2];
                bus.transferir(d, false, VELOCIDAD, &mut [Tramo::Escribir(&[registro]), Tramo::Leer(&mut b)], PLAZO_MS).ok()?;
                Some(u16::from_be_bytes(b))
            };
            palabra(0).is_some_and(|c| c & 0xff00 == 0) && palabra(1).is_some_and(|c| c & 0xf800 == 0)
        })
        .collect()
}

/// Donde las placas y las memorias ponen su controlador de luces ENE. Ninguna
/// cae en las de los SPD.
const ENE: [u16; 18] = [0x39, 0x3a, 0x3b, 0x3c, 0x3d, 0x40, 0x4e, 0x4f, 0x66, 0x67, 0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77];

/// Los ENE se reconocen solo leyendo: sus órdenes 0xA0 a 0xAF devuelven 0 a 15.
/// Usarlos, hasta para leer un registro suyo, es escribirles: donde el bus no deja
/// escribir no se buscan.
pub(crate) fn luces(bus: &dyn BusI2c, compuerta: &Compuerta, ocupadas: &[u16]) -> Vec<u16> {
    ENE.into_iter()
        .filter(|d| !ocupadas.contains(d) && bus.se_escribe(*d))
        .filter(|&d| (0..16u8).all(|i| leer(bus, compuerta, d, 0xa0 + i).is_ok_and(|v| v == i)))
        .collect()
}
