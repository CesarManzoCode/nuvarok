//! El autorrefresco: el monitor repite solo la imagen que no cambia y la
//! gráfica deja de mandarla. PSR y PSR2 en el panel; Panel Replay por
//! DisplayPort desde Meteor Lake. Lo que se escribe en la imagen sin cambiar de
//! búfer no se nota, así que solo se enciende con el perfil de ahorro.

use alloc::string::String;

use controlador::fallo::Fallo;
use pantalla::canal_aux::{self, Aux};

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;
use crate::tiempos::{self, tub};

// Respecto de la base del transcodificador.
const DP2_CTL: u32 = 0xa0;
const DP2_REPLAY: u32 = 1 << 30;
const CTL: u32 = 0x800;
const ESTADO: u32 = 0x840;
const DEPURAR: u32 = 0x860;
const CTL2: u32 = 0x900;
const SEGUIMIENTO: u32 = 0x910;
const ESTADO2: u32 = 0x940;
const ENCENDIDO: u32 = 1 << 31;
const CUADRO_ENTERO: u32 = 1 << 13;
/// Escribir la superficie viva del puntero despierta al panel.
const CURSOR_VIVO: u32 = 0x700ac;

const DPCD_PSR: u32 = 0x070;
const DPCD_REPLAY: u32 = 0x0b0;
const DPCD_EDP_CONFIG: u32 = 0x170;
const DPCD_REPLAY_CONFIG: u32 = 0x1b0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tipo {
    Psr,
    Psr2,
    Replay,
}

/// El mejor autorrefresco que admiten a la vez el monitor y la gráfica.
pub fn admite(chip: &Chip, aux: &mut dyn Aux, panel: bool, ancho: u32, alto: u32) -> Result<Option<Tipo>, Fallo> {
    if panel {
        let version = canal_aux::leer_uno(aux, DPCD_PSR)?;
        // PSR2 sigue los cambios por hardware hasta Raptor Lake; Jasper y
        // Elkhart Lake no lo tienen en su PHY.
        let psr2 = (9..=12).contains(&chip.pantalla)
            && !matches!(chip.familia, Familia::JasperLake | Familia::ElkhartLake)
            && ancho <= 2560
            && alto <= 1600;
        return Ok(match version {
            0 => None,
            1 => Some(Tipo::Psr),
            _ if psr2 => Some(Tipo::Psr2),
            _ => Some(Tipo::Psr),
        });
    }
    if chip.pantalla >= 14 && canal_aux::leer_uno(aux, DPCD_REPLAY)? & 1 != 0 {
        return Ok(Some(Tipo::Replay));
    }
    Ok(None)
}

/// Antes de Tiger Lake solo el transcodificador del panel lo tiene.
pub fn alcanza(chip: &Chip, trans: u32) -> bool {
    chip.transcodificador_nuevo() || trans == tiempos::TRANS_EDP
}

/// Con la salida ya mandando imagen.
pub fn encender(m: &Mmio, chip: &Chip, trans: u32, tipo: Tipo, aux: &mut dyn Aux) -> Result<(), Fallo> {
    // No despertar por la memoria, por el pin de presencia, por el reposo
    // largo ni (gen 9 y 10) por escribir registros que no son de imagen.
    let mut mascara = 1 << 27 | 1 << 26 | 1 << 25;
    if chip.pantalla < 20 {
        mascara |= 1 << 28;
    }
    if chip.pantalla <= 10 {
        mascara |= 1 << 16;
    }
    m.escribir(trans + DEPURAR, mascara);
    match tipo {
        Tipo::Psr => {
            // El enlace verifica la imagen guardada.
            canal_aux::escribir(aux, DPCD_EDP_CONFIG, &[1 << 2])?;
            canal_aux::escribir(aux, DPCD_EDP_CONFIG, &[1 << 2 | 1])?;
            // Seis cuadros quietos y las esperas de despertar más largas.
            let mut v = ENCENDIDO | 6 | 1 << 10 | 2 << 4 | 2 << 8;
            if chip.pantalla >= 11 {
                v |= 3 << 6;
            }
            if chip.pantalla < 20 {
                v |= 0x1f << 20;
            }
            m.escribir(trans + CTL, v);
        }
        Tipo::Psr2 => {
            canal_aux::escribir(aux, DPCD_EDP_CONFIG, &[1 << 4])?;
            canal_aux::escribir(aux, DPCD_EDP_CONFIG, &[1 << 4 | 1])?;
            m.escribir(trans + CTL, 0);
            if chip.pantalla >= 12 {
                m.escribir(trans + SEGUIMIENTO, 0);
            }
            // Seis cuadros quietos, ocho antes de mandar trozos, 2500 us de
            // despertar, el seguimiento de cambios del hardware y las ocho
            // líneas de espera más largas (0 antes de Tiger Lake).
            let mut v = ENCENDIDO | 1 << 30 | 6 | 8 << 4 | 2 << 8;
            if chip.pantalla >= 12 {
                v |= 3 << 13 | 3 << 10;
            }
            if (10..=12).contains(&chip.pantalla) {
                v |= 1 << 25;
            }
            m.escribir(trans + CTL2, v);
        }
        Tipo::Replay => {
            canal_aux::escribir(aux, DPCD_REPLAY_CONFIG, &[1])?;
            m.cambiar(trans + SEGUIMIENTO, 0, CUADRO_ENTERO);
            m.cambiar(trans + DP2_CTL, 0, DP2_REPLAY);
        }
    }
    Ok(())
}

/// La imagen cambió: el panel vuelve a recibirla.
pub fn despertar(m: &Mmio, tuberia: u8) {
    m.escribir(CURSOR_VIVO + tub(tuberia), 0);
}

/// Lo apaga en la gráfica y espera a que el enlace vuelva a lo normal.
pub fn apagar(m: &Mmio, trans: u32, tipo: Tipo, aux: Option<&mut dyn Aux>) -> Result<(), Fallo> {
    match tipo {
        Tipo::Psr => {
            m.cambiar(trans + CTL, ENCENDIDO, 0);
            m.esperar("PSR no sale", trans + ESTADO, 7 << 29, 0, 2_000_000)?;
        }
        Tipo::Psr2 => {
            m.cambiar(trans + CTL2, ENCENDIDO, 0);
            m.esperar("PSR2 no sale", trans + ESTADO2, 0xf << 28, 0, 2_000_000)?;
        }
        Tipo::Replay => {
            m.cambiar(trans + DP2_CTL, DP2_REPLAY, 0);
            m.esperar("Panel Replay no sale", trans + ESTADO2, 0xf << 28, 0, 2_000_000)?;
        }
    }
    // Un monitor que ya no está no contesta: en la gráfica ya quedó apagado.
    if let Some(aux) = aux {
        let registro = if tipo == Tipo::Replay { DPCD_REPLAY_CONFIG } else { DPCD_EDP_CONFIG };
        let _ = canal_aux::escribir(aux, registro, &[0]);
    }
    Ok(())
}

pub fn nombre(tipo: Tipo) -> String {
    String::from(match tipo {
        Tipo::Psr => "PSR",
        Tipo::Psr2 => "PSR2",
        Tipo::Replay => "Panel Replay",
    })
}
