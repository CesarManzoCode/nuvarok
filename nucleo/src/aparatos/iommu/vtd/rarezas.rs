//! Defectos documentados de equipos Intel ante la traducción (fuentes en I-059).

use super::super::super::pci::{Direccion, Funcion, reg};
use crate::aparatos::ecam;

const INTEL: u16 = 0x8086;
/// Clase PCI de los controladores de pantalla.
const CLASE_PANTALLA: u8 = 0x03;

/// Puentes anfitrión de las series 4 (G4x, GM45).
const SERIE_4: [u16; 7] = [0x2A40, 0x2E00, 0x2E10, 0x2E20, 0x2E30, 0x2E40, 0x2E90];
/// Puentes anfitrión de los Core de primera generación con gráfica (Ironlake).
const IRONLAKE: [u16; 4] = [0x0040, 0x0044, 0x0062, 0x006A];

fn puente_anfitrion() -> u16 {
    let d = Direccion::nueva(0, 0, 0, 0);
    if ecam::leer16(d, reg::FABRICANTE) == INTEL { ecam::leer16(d, reg::APARATO) } else { 0 }
}

/// La unidad necesita que se le pida vaciar sus búferes de escritura aunque
/// no lo anuncie.
pub(super) fn oculta_vaciado() -> bool {
    SERIE_4.contains(&puente_anfitrion())
}

pub(super) fn es_pantalla(f: &Funcion) -> bool {
    f.clase == CLASE_PANTALLA
}

/// Por qué la gráfica integrada `f` no funciona con su DMA traducido.
pub(super) fn grafica_sin_traduccion(f: &Funcion) -> Option<&'static str> {
    if f.fabricante != INTEL || !es_pantalla(f) || f.direccion.bus != 0 {
        return None;
    }
    let puente = puente_anfitrion();
    if SERIE_4.contains(&puente) {
        return Some("las gráficas de la serie 4 fallan con la traducción encendida");
    }
    if IRONLAKE.contains(&puente) {
        return Some("las gráficas Ironlake se cuelgan al invalidar traducciones");
    }
    // Broadwell: 16xy, con x de 0 a 3 (GT1 a la reservada) e y de variante.
    let variante = f.aparato & 0xF;
    if f.aparato & 0xFFC0 == 0x1600 && matches!(variante, 0x2 | 0x6 | 0xA | 0xB | 0xD | 0xE) {
        return Some("las gráficas Broadwell fallan con la traducción encendida");
    }
    None
}
