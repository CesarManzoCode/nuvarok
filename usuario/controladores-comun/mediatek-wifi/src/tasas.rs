//! Las tasas como las numeran los chips MediaTek: modo (CCK, OFDM, HT, VHT,
//! HE, EHT) e índice.

use controlador::familias::wifi::{Ancho, TASAS_LEGADAS, Tasa};

pub const MODO_CCK: u8 = 0;
pub const MODO_OFDM: u8 = 1;
pub const MODO_HT: u8 = 2;
pub const MODO_HT_GF: u8 = 3;
pub const MODO_VHT: u8 = 4;
pub const MODO_HE_SU: u8 = 8;
pub const MODO_HE_EXT: u8 = 9;
pub const MODO_HE_TB: u8 = 10;
pub const MODO_HE_MU: u8 = 11;
pub const MODO_EHT_SU: u8 = 13;
pub const MODO_EHT_TRIG: u8 = 14;
pub const MODO_EHT_MU: u8 = 15;

/// El índice de hardware de cada tasa OFDM, de 6 a 54 Mbit/s.
const OFDM: [u8; 8] = [11, 15, 10, 14, 9, 13, 8, 12];

/// Modo e índice de una tasa de `TASAS_LEGADAS` (por su posición).
pub fn legada(posicion: usize) -> (u8, u8) {
    match posicion {
        0..=3 => (MODO_CCK, posicion as u8),
        _ => (MODO_OFDM, OFDM[(posicion - 4).min(7)]),
    }
}

/// La posición en `TASAS_LEGADAS` de la más baja que hay en el mapa `tasas`, o la
/// obligatoria de la banda si el mapa está vacío.
pub fn mas_baja(tasas: u16, solo_ofdm: bool) -> usize {
    let primera = if solo_ofdm { 4 } else { 0 };
    (primera..TASAS_LEGADAS.len()).find(|i| tasas & (1 << i) != 0).unwrap_or(primera)
}

/// Lo que se sabe de una tasa leída del chip. `indice` es el MCS (o el índice de
/// hardware en CCK y OFDM) y `flujos` empieza en 1.
pub fn de_chip(modo: u8, indice: u8, flujos: u8, ancho: Ancho, gi: u8, dcm: bool) -> Option<Tasa> {
    let flujos = flujos.max(1);
    Some(match modo {
        MODO_CCK => Tasa::Legado { x100k: TASAS_LEGADAS[usize::from(indice & 3)], preambulo_corto: indice & 4 != 0 },
        MODO_OFDM => {
            let i = OFDM.iter().position(|v| *v == indice)?;
            Tasa::Legado { x100k: TASAS_LEGADAS[4 + i], preambulo_corto: false }
        }
        MODO_HT | MODO_HT_GF => Tasa::Ht { mcs: indice & 31, ancho, gi_corto: gi != 0 },
        MODO_VHT => Tasa::Vht { mcs: indice & 15, flujos, ancho, gi_corto: gi != 0 },
        MODO_HE_SU | MODO_HE_EXT | MODO_HE_TB | MODO_HE_MU => Tasa::He { mcs: indice & 15, flujos, ancho, gi, dcm },
        MODO_EHT_SU | MODO_EHT_TRIG | MODO_EHT_MU => Tasa::Eht { mcs: indice & 15, flujos, ancho, gi },
        _ => return None,
    })
}
