//! La memoria de fábrica (eFuse): se lee byte a byte y se expande a su mapa
//! lógico, que trae la dirección, la potencia por canal, el cristal y el tipo de
//! placa. Cada chip pone esos campos en desplazamientos distintos.

use alloc::boxed::Box;

use controlador::fallo::Fallo;

use crate::bus::{Bus, TipoBus, esperar, m16};
use crate::chip::Chip;
use crate::regs as r;

pub(crate) const LARGO: usize = 512;
/// La firma de los primeros dos bytes del mapa.
const FIRMA: u16 = 0x8129;

pub(crate) fn byte(bus: &dyn Bus, donde: u16) -> Result<u8, Fallo> {
    bus.escribir8(r::EFUSE_CTRL + 1, donde as u8);
    let v = bus.leer8(r::EFUSE_CTRL + 2);
    bus.escribir8(r::EFUSE_CTRL + 2, (v & 0xfc) | ((donde >> 8) as u8 & 0x03));
    let v = bus.leer8(r::EFUSE_CTRL + 3);
    bus.escribir8(r::EFUSE_CTRL + 3, v & 0x7f);
    let mut leido = 0;
    esperar("el eFuse no entrega el byte", 1000, 10, || {
        leido = bus.leer32(r::EFUSE_CTRL);
        leido & (1 << 31) != 0
    })?;
    controlador::espera::pausa_us(50);
    Ok(bus.leer32(r::EFUSE_CTRL) as u8)
}

/// El mapa lógico entero. Los bytes que nadie escribió valen 0xff.
pub(crate) fn leer(bus: &dyn Bus) -> Result<Box<[u8; LARGO]>, Fallo> {
    bus.escribir8(r::EFUSE_ACCESS, r::EFUSE_ACCESS_ENABLE as u8);
    m16(bus, r::SYS_ISO_CTRL, 0, r::SYS_ISO_PWC_EV12V);
    m16(bus, r::SYS_FUNC, 0, r::SYS_FUNC_ELDR);
    m16(bus, r::SYS_CLKR, 0, r::SYS_CLK_LOADER_ENABLE | r::SYS_CLK_ANA8M);
    let resultado = expandir(bus);
    bus.escribir8(r::EFUSE_ACCESS, r::EFUSE_ACCESS_DISABLE as u8);
    if let Some(f) = bus.tomar_error() {
        return Err(f.en("leer el eFuse"));
    }
    resultado
}

fn expandir(bus: &dyn Bus) -> Result<Box<[u8; LARGO]>, Fallo> {
    let mut mapa = Box::new([0xffu8; LARGO]);
    let mut fisico = 0u16;
    let mut siguiente = |fisico: &mut u16| -> Result<u8, Fallo> {
        let v = byte(bus, *fisico)?;
        *fisico = fisico.saturating_add(1);
        Ok(v)
    };
    while usize::from(fisico) < LARGO {
        let cabeza = siguiente(&mut fisico)?;
        if cabeza == 0xff {
            break;
        }
        let (seccion, palabras) = if cabeza & 0x1f == 0x0f {
            let extra = siguiente(&mut fisico)?;
            if extra & 0x0f == 0x0f {
                continue;
            }
            (usize::from((cabeza & 0xe0) >> 5) | usize::from((extra & 0xf0) >> 1), extra & 0x0f)
        } else {
            (usize::from(cabeza >> 4), cabeza & 0x0f)
        };
        let mut lugar = seccion * 8;
        for n in 0..4 {
            // Un bit puesto dice que esa palabra no viene.
            if palabras & (1 << n) != 0 {
                lugar += 2;
                continue;
            }
            for _ in 0..2 {
                let v = siguiente(&mut fisico)?;
                if let Some(d) = mapa.get_mut(lugar) {
                    *d = v;
                }
                lugar += 1;
            }
        }
    }
    Ok(mapa)
}

/// Si el mapa trae su firma: sin ella la memoria está en blanco o no se leyó.
pub(crate) fn firmado(mapa: &[u8; LARGO]) -> bool {
    u16::from_le_bytes([mapa[0], mapa[1]]) == FIRMA
}

/// Dónde está la dirección de fábrica.
pub(crate) fn donde_mac(chip: Chip, bus: TipoBus) -> usize {
    match (chip, bus) {
        (Chip::R8192C, _) => 0x16,
        (Chip::R8188E, TipoBus::Pci) => 0xd0,
        (Chip::R8188E, _) | (Chip::R8188F, TipoBus::Usb) => 0xd7,
        (Chip::R8188F, _) => 0x11a,
        (Chip::R8192E, TipoBus::Pci) => 0xd0,
        (Chip::R8192E, _) => 0xd7,
        (Chip::R8723A, TipoBus::Pci) => 0x67,
        (Chip::R8723A, _) => 0xc6,
        (Chip::R8723B, TipoBus::Pci) => 0xd0,
        (Chip::R8723B, TipoBus::Usb) => 0x107,
        (Chip::R8723B, TipoBus::Sdio) => 0x11a,
    }
}
