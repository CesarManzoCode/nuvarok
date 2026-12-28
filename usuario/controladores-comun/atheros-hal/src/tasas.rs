//! Los códigos de velocidad del chip (los mismos en ath5k y ath9k) y cuánto
//! tarda una trama en el aire.

use controlador::familias::wifi::{Ancho, Tasa};

/// (código, 100 kbit/s) de 802.11b y de 802.11a/g.
pub const LEGADAS: [(u8, u16); 12] = [
    (0x1b, 10),
    (0x1a, 20),
    (0x19, 55),
    (0x18, 110),
    (0x0b, 60),
    (0x0f, 90),
    (0x0a, 120),
    (0x0e, 180),
    (0x09, 240),
    (0x0d, 360),
    (0x08, 480),
    (0x0c, 540),
];

/// Bit del código CCK que pide preámbulo corto (no existe a 1 Mbit/s).
pub const PREAMBULO_CORTO: u8 = 0x04;
/// Bit de los códigos HT; el resto es el MCS.
pub const HT: u8 = 0x80;

/// El código de una velocidad. `None` si el chip no puede con ella.
pub fn codigo(t: Tasa) -> Option<u8> {
    match t {
        Tasa::Legado { x100k, preambulo_corto } => LEGADAS.iter().find(|l| l.1 == x100k).map(|l| {
            if preambulo_corto && es_cck(x100k) && x100k != 10 { l.0 | PREAMBULO_CORTO } else { l.0 }
        }),
        Tasa::Ht { mcs, .. } => (mcs < 32).then_some(HT | mcs),
        _ => None,
    }
}

/// La velocidad de un código que anotó el chip.
pub fn de_codigo(codigo: u8, es_40: bool, gi_corto: bool) -> Option<Tasa> {
    if codigo & HT != 0 {
        let ancho = if es_40 { Ancho::M40 } else { Ancho::M20 };
        return Some(Tasa::Ht { mcs: codigo & 0x7f, ancho, gi_corto });
    }
    if let Some(l) = LEGADAS.iter().find(|l| l.0 == codigo) {
        return Some(Tasa::Legado { x100k: l.1, preambulo_corto: false });
    }
    LEGADAS
        .iter()
        .find(|l| es_cck(l.1) && l.1 != 10 && l.0 | PREAMBULO_CORTO == codigo)
        .map(|l| Tasa::Legado { x100k: l.1, preambulo_corto: true })
}

pub fn es_cck(x100k: u16) -> bool {
    matches!(x100k, 10 | 20 | 55 | 110)
}

/// Microsegundos en el aire de `largo` bytes (con su FCS) a la velocidad `t`.
pub fn duracion_us(t: Tasa, largo: usize, es_5g: bool) -> u32 {
    let bits = u32::try_from(largo).unwrap_or(u32::MAX / 16).min(1 << 24).saturating_mul(8);
    match t {
        Tasa::Legado { x100k, preambulo_corto } if es_cck(x100k) => {
            let preambulo = if preambulo_corto && x100k != 10 { 96 } else { 192 };
            preambulo + (bits * 10).div_ceil(u32::from(x100k.max(10)))
        }
        Tasa::Legado { x100k, .. } => {
            // Símbolos de 4 us, con 16 bits de servicio y 6 de cola; en 2,4 GHz,
            // 6 us más de extensión de señal.
            let por_simbolo = u32::from(x100k.max(60)) * 4 / 10;
            20 + 4 * (bits + 22).div_ceil(por_simbolo.max(1)) + if es_5g { 0 } else { 6 }
        }
        Tasa::Ht { mcs, ancho, gi_corto } => {
            let (bps, flujos) = ht(mcs, ancho);
            let simbolos = (bits + 22).div_ceil(bps);
            let datos = if gi_corto { (simbolos * 18).div_ceil(5) } else { simbolos * 4 };
            // L-STF, L-LTF, L-SIG, HT-SIG, HT-STF y un HT-LTF por flujo (4 con 3).
            let ltf = if flujos == 3 { 4 } else { flujos };
            8 + 8 + 4 + 8 + 4 + 4 * ltf + datos + if es_5g { 0 } else { 6 }
        }
        _ => 0,
    }
}

/// Bits por símbolo y flujos de un MCS de HT (0 a 31).
pub fn ht(mcs: u8, ancho: Ancho) -> (u32, u32) {
    const VEINTE: [u32; 8] = [26, 52, 78, 104, 156, 208, 234, 260];
    const CUARENTA: [u32; 8] = [54, 108, 162, 216, 324, 432, 486, 540];
    let flujos = u32::from(mcs.min(31) / 8 + 1);
    let base = if matches!(ancho, Ancho::M40) { CUARENTA } else { VEINTE };
    (base[usize::from(mcs % 8)] * flujos, flujos)
}
