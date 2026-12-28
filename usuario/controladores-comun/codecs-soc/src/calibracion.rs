//! Dónde deja el fabricante la calibración de los altavoces en variables de
//! UEFI, y qué máquinas tienen amplificadores que la usan. Quien lanza el
//! servicio de sonido lee con esto solo las de los amplificadores que el ACPI
//! describe.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::acpi::{InfoAparatoAcpi, tiene};
use nv::interfaz::GuidEfi;

pub(crate) const LENOVO: GuidEfi = GuidEfi::nuevo(0x1f52_d2a1, 0xbb3a, 0x457d, [0xbc, 0x09, 0x43, 0xa3, 0xf4, 0x31, 0x0a, 0x92]);
pub(crate) const DELL: GuidEfi = GuidEfi::nuevo(0xcc92_382d, 0x6337, 0x41cb, [0xa8, 0x8b, 0x8e, 0xce, 0x74, 0x91, 0xea, 0x9f]);
pub(crate) const HP: GuidEfi = GuidEfi::nuevo(0x02f9_af02, 0x7734, 0x4233, [0xb4, 0x3d, 0x93, 0xfe, 0x5a, 0xa3, 0x5d, 0xb3]);
const HP_CIRRUS: GuidEfi = GuidEfi::nuevo(0x5355_9579, 0x8753, 0x4f5c, [0x91, 0x30, 0xe8, 0x2a, 0xcf, 0xb8, 0xd8, 0x93]);

/// CS35L56 y CS35L63: HP la guarda con su propio nombre; los demás, con el de
/// Cirrus (que va bajo el GUID de HP).
pub(crate) const CS35L56: [(&str, GuidEfi); 2] = [("SmartAmpCalibrationData", HP_CIRRUS), ("CirrusSmartAmpCalibrationData", HP)];

/// TAS2781: el mismo contenido bajo uno de dos nombres y el GUID del fabricante.
pub(crate) const TAS2781_GUIDS: [GuidEfi; 3] = [LENOVO, DELL, HP];
pub(crate) const TAS2781_NOMBRES: [&str; 2] = ["CALI_DATA", "SmartAmpCalibrationData"];

/// TAS2563: un valor por variable (`R0_1`, `R0_Low_1`…), de Lenovo.
pub(crate) const TAS2563_NOMBRES: [&str; 5] = ["R0", "R0_Low", "InvR0", "Power", "TLim"];
/// Cuántos TAS2563 de una máquina se miran.
const TAS2563_MAXIMO: usize = 8;

/// El nombre de la variable `cual` del TAS2563 número `n` (desde 1).
pub(crate) fn tas2563(cual: &str, n: usize) -> String {
    format!("{cual}_{n}")
}

/// Un periférico SoundWire CS35L56 o CS35L63, por su `_ADR` (fabricante en los
/// bits 39..24 y pieza en los 23..8).
fn cirrus_soundwire(a: &InfoAparatoAcpi) -> bool {
    a.tiene & tiene::ADR != 0
        && (a.direccion >> 24) & 0xffff == 0x01fa
        && matches!((a.direccion >> 8) & 0xffff, 0x3556 | 0x3557 | 0x3562 | 0x3563)
}

/// Las variables que hay que leer para los amplificadores que describe el ACPI;
/// ninguna si no tiene de estos.
pub fn variables(aparatos: &[InfoAparatoAcpi]) -> Vec<(String, GuidEfi)> {
    let presente = |quiere: &dyn Fn(&InfoAparatoAcpi) -> bool| aparatos.iter().any(|a| a.estado & 0x09 != 0 && quiere(a));
    let mut v = Vec::new();
    if presente(&|a| a.es("CSC355C") || a.es("CSC356C") || cirrus_soundwire(a)) {
        v.extend(CS35L56.iter().map(|(n, g)| (String::from(*n), *g)));
    }
    if presente(&|a| a.es("TXNW2781") || a.es("TIAS2781")) {
        for guid in TAS2781_GUIDS {
            v.extend(TAS2781_NOMBRES.iter().map(|n| (String::from(*n), guid)));
        }
    }
    if presente(&|a| a.es("TXNW2563")) {
        for n in 1..=TAS2563_MAXIMO {
            v.extend(TAS2563_NOMBRES.iter().map(|cual| (tas2563(cual, n), LENOVO)));
        }
    }
    v
}
