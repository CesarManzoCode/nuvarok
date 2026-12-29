//! Los ajustes del enlace con el equipo antes de cargar el firmware (PCIe) y
//! después de preparar el MAC (USB). En PCIe parte de ellos van por el puerto
//! MDIO, que escribe en el transceptor del propio chip.

use alloc::format;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use controlador::buses::usb::Velocidad;
use realtek_wifi::Regs;

use crate::chip::Chip;
use crate::transporte::Bus;

const MDIO: u32 = 0x10a0;
const MDIO_DATO_ESCRITO: u32 = 0x10a4;
const MDIO_DATO_LEIDO: u32 = 0x10a6;
const MDIO_LEER: u16 = 1 << 9;
const MDIO_ESCRIBIR: u16 = 1 << 8;

/// Las dos generaciones del transceptor, cada una con sus páginas.
const GENERACIONES: [u8; 2] = [0, 1];

fn mdio_orden(r: &mut Regs<Bus>, gen2: u8, dir: u8, orden: u16) -> Result<(), Fallo> {
    r.e8(MDIO, dir & 0x1f);
    let pagina = u16::from(dir >= 0x20) + 2 * u16::from(gen2);
    let v = r.l16(MDIO);
    r.e16(MDIO, (v & !(0x3 << 12)) | pagina << 12);
    r.poner16(MDIO, orden);
    let libre = espera::hasta(2_000, || r.l16(MDIO) & orden == 0);
    r.comprobar("usar el puerto MDIO")?;
    if libre {
        Ok(())
    } else {
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("el transceptor PCIe no contestó en el registro {dir:#04x}")))
    }
}

/// Cambia los bits de `mascara` por `valor` en un registro del transceptor.
fn mdio_campo(r: &mut Regs<Bus>, gen2: u8, dir: u8, mascara: u16, valor: u16) -> Result<(), Fallo> {
    mdio_orden(r, gen2, dir, MDIO_LEER)?;
    let v = r.l16(MDIO_DATO_LEIDO);
    let nuevo = (v & !mascara) | (valor.wrapping_shl(mascara.trailing_zeros()) & mascara);
    r.e16(MDIO_DATO_ESCRITO, nuevo);
    mdio_orden(r, gen2, dir, MDIO_ESCRIBIR)
}

fn es_885xb(chip: Chip) -> bool {
    matches!(chip, Chip::R8852b | Chip::R8852bt | Chip::R8851b)
}

/// Alimentación, filtros y relojes del enlace PCIe, antes de parar el acceso a
/// memoria.
pub fn pcie_antes(r: &mut Regs<Bus>, chip: Chip, corte: u8) -> Result<(), Fallo> {
    let a = chip == Chip::R8852a;
    let c = chip == Chip::R8852c;
    let ab = a || es_885xb(chip);
    if a {
        r.poner32(0x1000, 0x4);
        for gen2 in GENERACIONES {
            mdio_campo(r, gen2, 0x24, 0xf00, 0)?;
        }
        for gen2 in GENERACIONES {
            mdio_campo(r, gen2, 0x26, 0xc000, 0)?;
        }
    }
    if c {
        r.quitar16(0x3848, 0xf00);
        r.quitar16(0x38c8, 0xf00);
    }
    if ab {
        r.quitar32(0x1008, 0x20);
        r.quitar32(0x0004, 0x4000);
        r.poner32(0x0070, 0x8000);
        r.quitar32(0x0070, 0x4000);
    } else if c {
        r.quitar32(0x0070, 0x8000);
    }
    if es_885xb(chip) {
        mdio_campo(r, 0, 0x1b, 0xf000, 1)?;
        mdio_campo(r, 0, 0x1d, 0x000c, 3)?;
    }
    // Despertar el enlace.
    r.poner32(0x0074, 1 << 5);
    if c {
        r.poner32(0x303c, 1 << 4);
        r.quitar32(0x303c, 1 << 4);
        if corte == 0 {
            r.poner32(0x0070, 0x2000);
            r.poner32(0x00cc, 1 << 2);
            r.poner32(0x0078, 1 << 4);
            r.quitar32(0x00cc, 1 << 2);
        }
        r.quitar32(0x3008, 0x4);
        r.poner32(0x3008, 0x40);
        // Recuperación de la entrada/salida colgada, a los 6 ms.
        for d in [0x3104, 0x3110, 0x311c] {
            r.e32(d, 72_000);
        }
        for d in [0x3100, 0x310c, 0x3118] {
            r.poner32(d, 0x8);
        }
        r.quitar32(0x3124, 0x8);
    } else {
        r.quitar32(0x13f0, 0x10);
        let v = r.l32(0x11d8);
        r.e32(0x11d8, (v & !0xf0) | 8 << 4 | 0x3);
        r.poner32(0x11c0, 0x3);
        r.poner_campo32(0x13f0, 0x3, 0x1);
        if a {
            r.poner32(0x13f0, 1 << 20);
        }
        r.poner32(0x1000, 1 << 22 | 1 << 23);
    }
    r.comprobar("ajustar el enlace PCIe")
}

/// El modo de las transferencias: ráfagas, etiquetas, esperas y formato de las
/// direcciones. Se hace con el acceso a memoria parado.
pub fn pcie_modo(r: &mut Regs<Bus>, chip: Chip, corte: u8) {
    if chip == Chip::R8852a && corte == 1 {
        r.poner32(0x1000, 0x20 | 0x10);
    }
    if chip == Chip::R8852c {
        r.poner_campo32(0x1000, 0x3, 2);
        r.poner_campo32(0x1000, 0x300, 1);
        r.poner_campo32(0x1204, 0x7, 7);
        r.poner_campo32(0x1000, 0xf000_0000, 1);
        r.poner_campo32(0x1000, 0x0f00_0000, 1);
    } else {
        r.poner_campo32(0x1000, 0x700, 7);
        r.poner_campo32(0x1000, 0x1c000, 3);
        r.poner32(0x1000, 0x1000);
        r.poner_campo32(0x13f0, 0x7_0000, 7);
        r.poner_campo32(0x1004, 0x0f00_0000, 1);
        r.poner_campo32(0x1004, 0x000f_0000, 1);
    }
    r.poner32(0x8810, 0x1);
    r.quitar32(0x9a00, 0x2);
}

/// Lo que el PCIe pide con el MAC ya preparado: direcciones de 8 bytes en los
/// descriptores de envío y la entrada/salida libre.
pub fn pcie_despues(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    if chip == Chip::R8852a {
        r.poner32(0x8410, 0x20);
    }
    if chip == Chip::R8852a || es_885xb(chip) {
        r.poner32(0x8810, 0x1);
        r.quitar32(0x9a00, 0x2);
    }
    r.quitar32(0x1010, 1 << 19 | 1 << 20);
    r.comprobar("abrir el acceso a memoria del PCIe")
}

/// La recepción por SDIO: sin ráfagas de la memoria de paquetes y juntando
/// varias tramas en cada lectura.
pub fn sdio_despues(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    r.quitar32(0x8908, 1 << 24);
    let v = r.l32(0x8900);
    r.e32(0x8900, 1 << 31 | 1 << 30 | (v & 1 << 29) | 1 << 8 | 0xff);
    r.poner_campo32(0x8904, 0xff00, 1);
    r.poner_campo32(0x8904, 0x00ff, 6);
    if chip == Chip::R8852a {
        // El 8852A por SDIO añade su información delante de lo recibido.
        r.poner_campo32(0xce00, 0x700, 2);
    }
    r.comprobar("preparar la recepción por SDIO")
}

/// Los puntos de entrada y salida y la agregación de recepción por USB.
pub fn usb_despues(r: &mut Regs<Bus>, chip: Chip, velocidad: Velocidad) -> Result<(), Fallo> {
    let c = chip == Chip::R8852c;
    r.quitar32(if c { 0x5114 } else { 0x1114 }, 1 << 31);
    let (tamano, super_) = match velocidad {
        Velocidad::Super | Velocidad::SuperPlus => (0, true),
        Velocidad::Alta => (1, false),
        _ => (2, false),
    };
    r.e8(0x8908, tamano);
    let (punto, rafaga) = if c { (0x5060, 0x5069) } else { (0x1060, 0x1069) };
    for p in [5u8, 6, 7, 9, 10, 11, 12] {
        r.poner_campo8(punto, 0x0f, p);
        r.e8(rafaga, 1);
    }
    match chip {
        Chip::R8852c => {
            let tiempo = if super_ { 1 } else { 32 };
            r.e32(0x6000, 1 << 31 | 255 << 16 | tiempo << 8 | 20);
            r.e32(0x6004, 0x1f);
        }
        Chip::R8852a | Chip::R8852b | Chip::R8851b => r.e32(0x8900, 1 << 31 | 32 << 8 | 5),
        _ => {}
    }
    r.comprobar("preparar los puntos USB")
}
