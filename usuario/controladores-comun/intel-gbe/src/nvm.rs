//! La memoria no volátil, de donde sale la MAC cuando el chip no la dejó ya en
//! `RAL0`/`RAH0`: EEPROM por `EERD` o bit a bit por `EECD`, y la región GbE de
//! la flash del chipset en ICH y PCH.

use controlador::pci::Registros;
use controlador::{Fallo, espera};

use crate::regs::{self, Regs};

/// Las tres primeras palabras de la NVM son la MAC.
pub fn mac_de_palabras(mut leer: impl FnMut(u16) -> Result<u16, Fallo>) -> Result<[u8; 6], Fallo> {
    let mut mac = [0u8; 6];
    for (n, par) in mac.chunks_mut(2).enumerate() {
        par.copy_from_slice(&leer(n as u16)?.to_le_bytes());
    }
    Ok(mac)
}

/// Cómo pide una palabra el registro `EERD`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Eerd {
    /// 82540/82545/82546: listo en el bit 4, dirección desde el 8.
    Pci,
    /// PCIe (82571 en adelante): listo en el bit 1, dirección desde el 2.
    Pcie,
}

pub fn leer_eerd(regs: &Regs, forma: Eerd, palabra: u16) -> Result<u16, Fallo> {
    let (listo, corrimiento) = match forma {
        Eerd::Pci => (1u32 << 4, 8),
        Eerd::Pcie => (1u32 << 1, 2),
    };
    regs.escribir(regs::EERD, (u32::from(palabra) << corrimiento) | 1);
    let v = regs.esperar("leer una palabra de la EEPROM (EERD)", 10_000, regs::EERD, listo, listo)?;
    Ok((v >> 16) as u16)
}

/// I225/I226: `EERD` está en 0x12014 (bit 0 empezar, bit 1 listo, dirección
/// desde el 2).
pub fn leer_eerd_i225(regs: &Regs, palabra: u16) -> Result<u16, Fallo> {
    const EERD_I225: usize = 0x12014;
    regs.escribir(EERD_I225, (u32::from(palabra) << 2) | 1);
    let v = regs.esperar("leer una palabra de la NVM (EERD)", 100_000, EERD_I225, 2, 2)?;
    Ok((v >> 16) as u16)
}

const SK: u32 = 1 << 0;
const CS: u32 = 1 << 1;
const DI: u32 = 1 << 2;
const DO: u32 = 1 << 3;
const REQ: u32 = 1 << 6;
const GNT: u32 = 1 << 7;
const ADDR_16: u32 = 1 << 10;
const MICROWIRE_8: u32 = 1 << 9;
const SPI: u32 = 1 << 13;

fn pulso(regs: &Regs, mut e: u32) -> u32 {
    regs.escribir(regs::EECD, e | SK);
    espera::pausa_us(50);
    let leido = regs.leer(regs::EECD);
    e &= !SK;
    regs.escribir(regs::EECD, e);
    espera::pausa_us(50);
    leido
}

fn sacar(regs: &Regs, e: u32, valor: u32, bits: u32) {
    for n in (0..bits).rev() {
        let v = if valor & (1 << n) != 0 { e | DI } else { e & !DI };
        regs.escribir(regs::EECD, v);
        espera::pausa_us(1);
        pulso(regs, v);
    }
}

/// Bit a bit: Microwire, o SPI en los 82541/82547. `con_permiso` pide la
/// EEPROM al hardware (82540 en adelante).
pub fn leer_bits(regs: &Regs, con_permiso: bool, palabra: u16) -> Result<u16, Fallo> {
    let mut e = regs.leer(regs::EECD) & !(SK | CS | DI);
    if con_permiso {
        regs.escribir(regs::EECD, e | REQ);
        if let Err(f) = regs.esperar("que el chip ceda la EEPROM (EECD.GNT)", 100_000, regs::EECD, GNT, GNT) {
            regs.cambiar(regs::EECD, REQ, 0);
            return Err(f);
        }
        e |= REQ;
    }
    let spi = regs.leer(regs::EECD) & SPI != 0;
    if spi {
        // Elegida con CS en bajo.
        regs.escribir(regs::EECD, e);
        espera::pausa_us(50);
        let largo = if e & ADDR_16 != 0 { 16 } else { 8 };
        let byte = u32::from(palabra) * 2;
        let orden = 0x03 | if largo == 8 && byte >= 256 { 0x08 } else { 0 };
        sacar(regs, e, orden, 8);
        sacar(regs, e, byte, largo);
    } else {
        e |= CS;
        regs.escribir(regs::EECD, e);
        let largo = if e & MICROWIRE_8 != 0 { 8 } else { 6 };
        sacar(regs, e, 0b110, 3);
        sacar(regs, e, u32::from(palabra), largo);
    }
    e &= !DI;
    let mut v = 0u16;
    for _ in 0..16 {
        v = (v << 1) | u16::from(pulso(regs, e) & DO != 0);
    }
    regs.escribir(regs::EECD, if spi { e | CS } else { e & !CS });
    pulso(regs, if spi { e | CS } else { e & !CS });
    if con_permiso {
        regs.cambiar(regs::EECD, REQ, 0);
    }
    Ok(if spi { v.swap_bytes() } else { v })
}

/// La flash del chipset (ICH8 a PCH), por secuencia de hardware.
pub enum Flash<'a> {
    /// ICH8 a Lewisburg: sus registros están en BAR1.
    Bar1(&'a Registros),
    /// Desde SPT (I219): en BAR0 + 0xE000 y solo de 32 en 32 bits.
    Spt(&'a Regs),
}

const GFPREG: usize = 0x00;
const HSFSTS: usize = 0x04;
const HSFCTL: usize = 0x06;
const FADDR: usize = 0x08;
const FDATA0: usize = 0x10;
const SPT_BASE: usize = 0xe000;
const STRAP: usize = 0x000c;

impl Flash<'_> {
    fn leer32(&self, d: usize) -> u32 {
        match self {
            Flash::Bar1(r) => r.leer32(d),
            Flash::Spt(r) => r.leer(SPT_BASE + d),
        }
    }

    /// Lee 4 bytes de la dirección lineal `en` de la flash.
    fn leer_en(&self, en: u32) -> Result<u32, Fallo> {
        // FLCDONE, FLCERR y DAEL se borran escribiendo uno.
        let estado = match self {
            Flash::Bar1(r) => r.leer16(HSFSTS),
            Flash::Spt(r) => r.leer(SPT_BASE + HSFSTS) as u16,
        };
        if estado & (1 << 14) == 0 {
            return Err(Fallo::protocolo(alloc::format!("la flash no tiene descriptor válido (HSFSTS = {:#06x})", estado)));
        }
        let limpiar = estado | 0x7;
        let orden: u16 = 1 | (3 << 8);
        match self {
            Flash::Bar1(r) => {
                r.escribir16(HSFSTS, limpiar);
                r.escribir32(FADDR, en);
                r.escribir16(HSFCTL, orden);
            }
            Flash::Spt(r) => {
                r.escribir(SPT_BASE + HSFSTS, u32::from(limpiar));
                r.escribir(SPT_BASE + FADDR, en);
                r.escribir(SPT_BASE + HSFSTS, u32::from(orden) << 16);
            }
        }
        debug_assert!(HSFCTL == HSFSTS + 2);
        let mut fin = 0;
        let bien = espera::hasta(500_000, || {
            fin = self.leer32(HSFSTS);
            fin & 1 != 0
        });
        if !bien || fin & 2 != 0 {
            return Err(Fallo::protocolo(alloc::format!("leer la flash en {:#x} falló (HSFSTS = {:#06x})", en, fin as u16)));
        }
        Ok(self.leer32(FDATA0))
    }

    /// La MAC del banco válido de la región GbE.
    pub fn mac(&self) -> Result<[u8; 6], Fallo> {
        let (base, banco) = match self {
            Flash::Bar1(r) => {
                let g = r.leer32(GFPREG);
                let base = (g & 0x1fff) << 12;
                let fin = (((g >> 16) & 0x1fff) + 1) << 12;
                (base, fin.saturating_sub(base) / 2)
            }
            Flash::Spt(r) => (0, (((r.leer(STRAP) >> 1) & 0x1f) + 1) * 0x1000 / 2),
        };
        // La palabra 0x13 lleva 10b en sus bits 15:14 en el banco que vale.
        for n in 0..2u32 {
            let inicio = base.wrapping_add(banco.wrapping_mul(n));
            let firma = (self.leer_en(inicio.wrapping_add(0x24))? >> 16) as u16;
            if firma & 0xc000 != 0x8000 {
                continue;
            }
            let a = self.leer_en(inicio)?.to_le_bytes();
            let b = self.leer_en(inicio.wrapping_add(4))?.to_le_bytes();
            return Ok([a[0], a[1], a[2], a[3], b[0], b[1]]);
        }
        Err(Fallo::protocolo("ningún banco de la NVM en la flash está marcado como válido"))
    }
}
