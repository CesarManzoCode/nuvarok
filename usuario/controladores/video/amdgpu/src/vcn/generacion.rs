//! Qué motor de video trae un chip y qué microcódigo le toca.

use alloc::format;
use alloc::string::String;

use super::registros::{self, Registros};
use crate::base::chips::{Version, prefijo_cezanne};

/// La versión del motor de las integradas que arranca `arranque`.
pub const DE_CEZANNE: Version = (2, 2, 0);
const PICASSO: u16 = 0x15d8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generacion {
    /// UVD 7, el decodificador de Vega anterior a VCN.
    Uvd7,
    V1,
    V2,
    /// VCN 3.0 y 3.1.
    V3,
    V4,
    /// VCN 4.0.5 y 4.0.6.
    V405,
    /// VCN 5.0 y 5.3.
    V5,
}

impl Generacion {
    /// La generación de una versión del bloque, si es de las que se manejan.
    pub fn de(version: Version) -> Option<Generacion> {
        match version {
            (7, 0 | 2, _) => Some(Generacion::Uvd7),
            (1, 0, _) => Some(Generacion::V1),
            (2, 0, _) | (2, 2, _) => Some(Generacion::V2),
            (3, _, _) => Some(Generacion::V3),
            (4, 0, 0 | 2 | 4) => Some(Generacion::V4),
            (4, 0, 5 | 6) => Some(Generacion::V405),
            (5, 0, 0) | (5, 3, _) => Some(Generacion::V5),
            _ => None,
        }
    }

    pub fn registros(self) -> &'static Registros {
        match self {
            // Comparte con VCN 1 los que se leen para el estado y el anillo.
            Generacion::Uvd7 | Generacion::V1 => &registros::V1,
            Generacion::V2 => &registros::V2,
            Generacion::V3 => &registros::V3,
            Generacion::V4 => &registros::V4,
            Generacion::V405 => &registros::V405,
            Generacion::V5 => &registros::V5,
        }
    }

    /// Desde VCN 4 hay una sola cola para decodificar y codificar.
    pub fn cola_unica(self) -> bool {
        matches!(self, Generacion::V4 | Generacion::V405 | Generacion::V5)
    }
}

/// El archivo del microcódigo del codificador de Vega, que va aparte.
pub fn firmware_codificador(version: Version, chip: &str) -> Option<&'static str> {
    Some(match version {
        (7, 0, _) if chip == "Vega 12" => "amdgpu/vega12_vce.bin",
        (7, 0, _) => "amdgpu/vega10_vce.bin",
        (7, 2, _) => "amdgpu/vega20_vce.bin",
        _ => return None,
    })
}

/// El archivo de microcódigo. `chip` es el nombre con que se reconoció y
/// `aparato` su número PCI.
pub fn firmware(version: Version, chip: &str, aparato: u16) -> String {
    let nombre = match version {
        (7, 0, _) if chip == "Vega 12" => return String::from("amdgpu/vega12_uvd.bin"),
        (7, 0, _) => return String::from("amdgpu/vega10_uvd.bin"),
        (7, 2, _) => return String::from("amdgpu/vega20_uvd.bin"),
        (1, 0, _) if chip == "Raven 2" => "raven2",
        (1, 0, _) if aparato == PICASSO => "picasso",
        (1, 0, _) => "raven",
        (2, 0, 0) => "navi10",
        (2, 0, 2) if chip == "Navi 12" => "navi12",
        (2, 0, 2) => "navi14",
        (2, 2, 0) => prefijo_cezanne(aparato),
        (3, 0, 0 | 64 | 192) if chip == "Navi 21" => "sienna_cichlid",
        (3, 0, 0 | 64 | 192) => "navy_flounder",
        (3, 0, 2) => "vangogh",
        (3, 0, 16) => "dimgrey_cavefish",
        (3, 0, 33) => "beige_goby",
        (3, 1, 1) => "yellow_carp",
        (a, b, c) => return format!("amdgpu/vcn_{a}_{b}_{c}.bin"),
    };
    format!("amdgpu/{nombre}_vcn.bin")
}
