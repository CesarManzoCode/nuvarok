//! Los pozos de energía de la pantalla: cada tubería y cada puerto viven en
//! uno que hay que tener pedido antes de tocar sus registros. Solo se
//! encienden; el que el firmware dejó encendido no se apaga.

use alloc::format;

use controlador::fallo::Fallo;

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

const CTL: u32 = 0x45404;
const CTL_DDI: u32 = 0x45454;
const CTL_AUX: u32 = 0x45444;
/// Bloques que ya copiaron sus fusibles tras encender el pozo general.
const FUSIBLES: u32 = 0x42000;

/// Pide el pozo `n` del registro `r` y espera su estado.
fn pedir(m: &Mmio, r: u32, n: u32) -> Result<(), Fallo> {
    let pedido = 2u32 << (n * 2);
    let estado = 1u32 << (n * 2);
    if m.leer(r) & (pedido | estado) == pedido | estado {
        return Ok(());
    }
    m.cambiar(r, 0, pedido);
    m.esperar(&format!("el pozo de energía {n} no encendió"), r, estado, estado, 2_000).map(|_| ())
}

fn general(m: &Mmio, chip: &Chip, n: u32, fusible: u32) -> Result<(), Fallo> {
    pedir(m, CTL, n)?;
    if chip.pantalla <= 14 {
        let bit = 1u32 << (27 - fusible);
        m.esperar("el pozo no cargó sus fusibles", FUSIBLES, bit, bit, 2_000)?;
    }
    Ok(())
}

/// El pozo de los puertos desde Lunar Lake (el bloque PICA).
const PICA: u32 = 0x16_fe04;
const PICA_PEDIDO: u32 = 1 << 31;
const PICA_ENCENDIDO: u32 = 1 << 30;

/// El pozo general que necesita el puerto y todo lo que no es la tubería A.
pub fn base(m: &Mmio, chip: &Chip) -> Result<(), Fallo> {
    match chip.pantalla {
        9 | 10 => {
            general(m, chip, 14, 1)?;
            general(m, chip, 15, 2)
        }
        v if v >= 20 => {
            pedir(m, CTL, 1)?;
            m.escribir(PICA, PICA_PEDIDO);
            m.esperar("el bloque de los puertos no encendió", PICA, PICA_ENCENDIDO, PICA_ENCENDIDO, 1_000).map(|_| ())
        }
        _ => {
            general(m, chip, 0, 1)?;
            general(m, chip, 1, 2)
        }
    }
}

pub fn tuberia(m: &Mmio, chip: &Chip, tuberia: u8) -> Result<(), Fallo> {
    base(m, chip)?;
    let t = u32::from(tuberia);
    match (chip.pantalla, tuberia) {
        (9 | 10, _) => Ok(()),
        (11, 1) => general(m, chip, 2, 3),
        (11, 2) => general(m, chip, 3, 4),
        (12, 1..=3) => {
            general(m, chip, 2, 3)?;
            if t >= 2 {
                general(m, chip, 3, 4)?;
            }
            if t >= 3 {
                general(m, chip, 4, 5)?;
            }
            Ok(())
        }
        (13.., 0..=3) => pedir(m, CTL, 5 + t),
        _ => Ok(()),
    }
}

/// El pozo del audio de la pantalla (su códec y sus registros): en Ice Lake a
/// Alder Lake S, el tercero; en los demás entra en los de `base`.
pub fn audio(m: &Mmio, chip: &Chip) -> Result<(), Fallo> {
    base(m, chip)?;
    match chip.pantalla {
        11 | 12 => general(m, chip, 2, 3),
        _ => Ok(()),
    }
}

/// El pozo de las señales y el del canal AUX de un puerto.
pub fn puerto(m: &Mmio, chip: &Chip, puerto: u8) -> Result<(), Fallo> {
    base(m, chip)?;
    let p = u32::from(puerto);
    match chip.pantalla {
        9 => {
            // A y E comparten; B, C y D van aparte.
            let n = if puerto == 0 || puerto == 4 { 1 } else { p + 1 };
            pedir(m, CTL, n)
        }
        10 if chip.familia == Familia::GeminiLake && puerto < 3 => {
            pedir(m, CTL, 1 + p)?;
            pedir(m, CTL, 8 + p)
        }
        11..=13 => {
            // Los de XE_LPD D y E van en los pozos 7 y 8.
            let n = if chip.pantalla == 13 && puerto >= 7 { p } else { p.min(15) };
            pedir(m, CTL_DDI, n)?;
            pedir(m, CTL_AUX, n)
        }
        _ => Ok(()),
    }
}

/// Los pozos de las señales y del canal AUX de un puerto USB-C (Ice Lake a
/// Alder Lake P, con el general ya pedido).
pub fn puerto_usb_c(m: &Mmio, puerto: u8) -> Result<(), Fallo> {
    let n = u32::from(puerto.min(8));
    pedir(m, CTL_DDI, n)?;
    pedir(m, CTL_AUX, n)
}

/// Reloj de la pantalla (CDCLK) en kHz, si se puede leer: limita el reloj de
/// píxel que una tubería aguanta.
pub fn reloj_pantalla_khz(m: &Mmio, chip: &Chip) -> Option<u32> {
    const CDCLK_CTL: u32 = 0x46000;
    if chip.pantalla >= 20 {
        return None;
    }
    let decimal = m.leer(CDCLK_CTL) & 0x7ff;
    (decimal != 0).then(|| (decimal + 2) * 500)
}
