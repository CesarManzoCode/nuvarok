//! Sonido y paquetes por HDMI y DisplayPort. La pantalla pone los datos del
//! monitor (ELD) donde el códec de audio de la gráfica los lee y, en HDMI, el
//! paquete AVI; el sonido lo lleva el servicio `sonido` por ese códec.
//!
//! El búfer de ELD está en un sitio distinto en cada familia: G45, el PCH
//! (Ibex Peak o Cougar Point), Valleyview/Cherryview y Haswell/Broadwell.

use controlador::Fallo;

use super::conectores::{Clase, Salida};
use super::modeset::TRANSCODIFICADOR_EDP;
use crate::chip::{Arquitectura, Chip, Plataforma};
use crate::mmio::Mmio;

/// Bit de audio de un puerto HDMI (y de salida de audio de uno DP).
const PUERTO_CON_SONIDO: u32 = 1 << 6;

/// Lo que cabe en el búfer de ELD.
const ELD_MAXIMO: usize = 84;

const G4X_ESTADO: usize = 0x620b4;
const G4X_DATOS: usize = 0x6210c;
const G4X_VALIDO: u32 = 1 << 14;
const G4X_DIRECCION: u32 = 0xf << 5;

/// Máscara del puntero de escritura del ELD en los registros del PCH.
const PCH_DIRECCION: u32 = 0x1f << 5;

const HSW_CONFIG: usize = 0x6_5000;
const HSW_DATOS: usize = 0x6_5050;
const HSW_CONTROL_ELD: usize = 0x6_50b4;
const HSW_PRESENCIA: usize = 0x6_50c0;

const N_INDICE: u32 = 1 << 29;
const N_PROGRAMADO: u32 = 1 << 28;
const RELOJ_HDMI: u32 = 0xf << 16;

/// Los relojes de píxel que el registro de audio de HDMI sabe nombrar.
const RELOJES: [u32; 10] = [25_175, 25_200, 27_000, 27_027, 54_000, 54_054, 74_176, 74_250, 148_352, 148_500];

/// Dónde están los registros de audio de una tubería en gen 4 a 7.
struct Bloque {
    datos: usize,
    estado: usize,
    config: usize,
    validez: usize,
}

fn bloque(chip: &Chip, tuberia: usize) -> Bloque {
    let paso = 0x100 * tuberia;
    match chip.plataforma {
        Plataforma::Valleyview | Plataforma::Cherryview => {
            Bloque { datos: 0x6_2050 + paso, estado: 0x6_20b4 + paso, config: 0x6_2000 + paso, validez: 0x6_20c0 }
        }
        Plataforma::Ironlake => {
            Bloque { datos: 0xe_2050 + paso, estado: 0xe_20b4 + paso, config: 0xe_2000 + paso, validez: 0xe_20c0 }
        }
        _ => Bloque { datos: 0xe_5050 + paso, estado: 0xe_50b4 + paso, config: 0xe_5000 + paso, validez: 0xe_50c0 },
    }
}

fn palabras(eld: &[u8]) -> impl Iterator<Item = u32> {
    eld.chunks(4).take(ELD_MAXIMO / 4).map(|c| {
        let mut p = [0u8; 4];
        for (a, b) in p.iter_mut().zip(c) {
            *a = *b;
        }
        u32::from_le_bytes(p)
    })
}

/// El valor del campo de reloj para HDMI; `None`, el registro no lo nombra.
fn reloj(khz: u32) -> Option<u32> {
    RELOJES.iter().position(|&r| r == khz).map(|i| (i as u32) << 16)
}

fn puerto(s: &Salida) -> usize {
    if s.dp { s.registro_dp } else { s.registro }
}

/// Si la salida puede llevar sonido.
pub fn admite(chip: &Chip, s: &Salida) -> bool {
    chip.plataforma != Plataforma::I965
        && matches!(s.clase, Clase::Digital)
        && (s.dp || s.hdmi)
        // El puerto A nunca lleva sonido.
        && s.letra != 0
}

/// Deja el ELD a la vista del códec y enciende el audio de la salida.
/// `trans` es el transcodificador de Haswell/Broadwell.
pub fn encender(chip: &Chip, regs: &Mmio, s: &Salida, tuberia: usize, trans: usize, khz: u32, eld: &[u8]) -> Result<(), Fallo> {
    if !admite(chip, s) || trans == TRANSCODIFICADOR_EDP {
        return Err(Fallo::no_soportado("sonido por este conector"));
    }
    if eld.len() > ELD_MAXIMO {
        return Err(Fallo::protocolo(alloc::format!(
            "el ELD de este monitor mide {} bytes y en el búfer de audio caben {}",
            eld.len(),
            ELD_MAXIMO
        )));
    }
    // El campo de reloj de HDMI solo nombra los relojes hasta 148,5 MHz; con
    // otro se pone el de 25,2 MHz, como hace el firmware de Intel.
    let campo = if s.dp { N_INDICE } else { reloj(khz).unwrap_or(1 << 16) };

    match chip.plataforma {
        Plataforma::G4x => {
            regs.cambiar(puerto(s), 0, PUERTO_CON_SONIDO);
            regs.cambiar(G4X_ESTADO, G4X_VALIDO | G4X_DIRECCION, 0);
            let caben = (regs.leer(G4X_ESTADO) >> 9 & 0x1f) as usize;
            let mut escritas = 0;
            for p in palabras(eld).take(caben) {
                regs.escribir(G4X_DATOS, p);
                escritas += 1;
            }
            for _ in escritas..caben {
                regs.escribir(G4X_DATOS, 0);
            }
            regs.cambiar(G4X_ESTADO, 0, G4X_VALIDO);
        }
        Plataforma::Haswell | Plataforma::Broadwell => {
            let paso = 0x100 * trans;
            let salida_audio = 1u32 << (2 + 4 * trans);
            let valido = 1u32 << (4 * trans);
            regs.escribir(HSW_PRESENCIA, (regs.leer(HSW_PRESENCIA) | salida_audio) & !valido);
            regs.cambiar(HSW_CONTROL_ELD + paso, PCH_DIRECCION, 0);
            for p in palabras(eld) {
                regs.escribir(HSW_DATOS + paso, p);
            }
            regs.cambiar(HSW_PRESENCIA, 0, valido);
            regs.cambiar(HSW_CONFIG + paso, N_INDICE | N_PROGRAMADO | RELOJ_HDMI, campo);
        }
        _ => {
            let b = bloque(chip, tuberia);
            let valido = 1u32 << (4 * usize::from(s.letra - 1));
            let p = puerto(s);
            regs.cambiar(p, 0, PUERTO_CON_SONIDO);
            regs.cambiar(b.validez, valido, 0);
            regs.cambiar(b.estado, PCH_DIRECCION, 0);
            for p in palabras(eld) {
                regs.escribir(b.datos, p);
            }
            regs.cambiar(b.validez, 0, valido);
            regs.cambiar(b.config, N_INDICE | N_PROGRAMADO | RELOJ_HDMI, campo);
        }
    }
    Ok(())
}

/// Quita el ELD y apaga el audio de la salida.
pub fn apagar(chip: &Chip, regs: &Mmio, s: &Salida, tuberia: usize, trans: usize) {
    if !admite(chip, s) || trans == TRANSCODIFICADOR_EDP {
        return;
    }
    match chip.plataforma {
        Plataforma::G4x => {
            regs.cambiar(G4X_ESTADO, G4X_VALIDO, 0);
            regs.cambiar(puerto(s), PUERTO_CON_SONIDO, 0);
        }
        Plataforma::Haswell | Plataforma::Broadwell => {
            regs.cambiar(HSW_PRESENCIA, (1u32 << (4 * trans)) | (1u32 << (2 + 4 * trans)), 0);
        }
        _ => {
            let b = bloque(chip, tuberia);
            let valido = 1u32 << (4 * usize::from(s.letra - 1));
            regs.cambiar(b.validez, valido, 0);
            regs.cambiar(puerto(s), PUERTO_CON_SONIDO, 0);
        }
    }
}

// --- La corriente del audio (Haswell y Broadwell) -------------------------------------------

/// El pozo de la pantalla (`HSW_PWR_WELL_CTL2`): pedido y estado del global (15).
const POZO: usize = 0x4_5404;
const POZO_PEDIDO: u32 = 1 << 31;
const POZO_ENCENDIDO: u32 = 1 << 30;
const LCPLL_CTL: usize = 0x13_0040;
const LCPLL_DE_FCLK: u32 = 1 << 21;
const FUSE_STRAP: usize = 0x4_2014;
const CDCLK_TOPADO: u32 = 1 << 24;

/// Si el códec de sonido es parte de la pantalla y la necesita encendida.
pub fn necesita_corriente(chip: &Chip) -> bool {
    matches!(chip.plataforma, Plataforma::Haswell | Plataforma::Broadwell)
}

/// Enciende el pozo donde viven el controlador de HD Audio de la pantalla y su
/// códec. No se apaga: lleva también las tuberías.
pub fn dar_corriente(regs: &Mmio) -> Result<(), Fallo> {
    regs.cambiar(POZO, 0, POZO_PEDIDO);
    regs.esperar("el pozo de la pantalla no encendió", POZO, POZO_ENCENDIDO, POZO_ENCENDIDO, 2_000)
}

/// El reloj de la pantalla en kHz: de él sale el BCLK del HD Audio.
pub fn reloj_pantalla_khz(chip: &Chip, regs: &Mmio) -> u32 {
    let lcpll = regs.gt_leer(LCPLL_CTL);
    let campo = lcpll >> 26 & 3;
    if lcpll & LCPLL_DE_FCLK != 0 {
        800_000
    } else if regs.gt_leer(FUSE_STRAP) & CDCLK_TOPADO != 0 || campo == 0 {
        450_000
    } else if chip.plataforma == Plataforma::Haswell {
        // Los de bajo consumo (0Axx) bajan a 337,5 MHz.
        if chip.id & 0xff00 == 0x0a00 { 337_500 } else { 540_000 }
    } else {
        match campo {
            1 => 540_000,
            2 => 337_500,
            _ => 675_000,
        }
    }
}

// --- El paquete AVI -------------------------------------------------------------------------

const DIP_ENCENDIDO: u32 = 1 << 31;
const DIP_PUERTO: u32 = 3 << 29;
const DIP_AVI: u32 = 1 << 21;
const DIP_CUAL: u32 = 3 << 19;
const DIP_CADA: u32 = 3 << 16;
const DIP_EN_CADA_CUADRO: u32 = 1 << 16;
const DIP_AVI_HSW: u32 = 1 << 12;
/// Lo que cabe en un paquete.
const DIP_BYTES: usize = 32;

/// El paquete como lo quiere el búfer de Intel: la cabecera, un hueco para su
/// código de corrección y detrás la suma y los datos.
fn al_bufer(paquete: &[u8; 32]) -> [u8; DIP_BYTES] {
    let mut b = [0u8; DIP_BYTES];
    b[..3].copy_from_slice(&paquete[..3]);
    b[4..].copy_from_slice(&paquete[3..31]);
    b
}

/// Manda el paquete AVI en cada cuadro por una salida HDMI ya encendida.
pub fn avi(chip: &Chip, regs: &Mmio, s: &Salida, tuberia: usize, trans: usize, paquete: &[u8; 32]) {
    if s.dp || !s.hdmi || chip.plataforma == Plataforma::I965 {
        return;
    }
    let datos = al_bufer(paquete);
    if chip.arquitectura() == Arquitectura::Ddi {
        if trans == TRANSCODIFICADOR_EDP {
            return;
        }
        let ctl = 0x6_0200 + 0x1000 * trans;
        regs.cambiar(ctl, DIP_AVI_HSW, 0);
        for (i, p) in palabras(&datos).enumerate() {
            regs.escribir(0x6_0220 + 0x1000 * trans + 4 * i, p);
        }
        regs.cambiar(ctl, 0, DIP_AVI_HSW);
        return;
    }
    let (ctl, reg_datos) = match chip.plataforma {
        Plataforma::G4x => (0x6_1170, 0x6_1178),
        Plataforma::Valleyview | Plataforma::Cherryview => match tuberia {
            0 => (0x6_0200, 0x6_0208),
            1 => (0x6_1170, 0x6_1174),
            _ => (0x6_11f0, 0x6_11f4),
        },
        _ => (0xe_0200 + 0x1000 * tuberia, 0xe_0208 + 0x1000 * tuberia),
    };
    let letra = u32::from(s.letra) << 29;
    let mut v = regs.leer(ctl) & !(DIP_PUERTO | DIP_CUAL | DIP_CADA | 0xf | DIP_AVI);
    // Cougar Point no deja quitar el AVI con los paquetes encendidos.
    if matches!(chip.plataforma, Plataforma::SandyBridge | Plataforma::IvyBridge) {
        v |= DIP_AVI;
    }
    v |= DIP_ENCENDIDO | letra;
    regs.escribir(ctl, v);
    let mut escritas = 0;
    for p in palabras(&datos) {
        regs.escribir(reg_datos, p);
        escritas += 4;
    }
    for _ in (escritas..DIP_BYTES).step_by(4) {
        regs.escribir(reg_datos, 0);
    }
    regs.escribir(ctl, v | DIP_AVI | DIP_EN_CADA_CUADRO);
    regs.asentar(ctl);
}
