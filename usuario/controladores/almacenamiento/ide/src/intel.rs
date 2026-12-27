//! Intel: PIIX3, PIIX4 e ICH (PATA), y los SATA de ICH en modo IDE.

use alloc::format;
use alloc::string::String;

use controlador::Fallo;

use crate::ajuste::{Ajuste, Cfg, Pedido, Puesto};
use crate::tiempos::ModoDma;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Familia {
    /// PIIX3: sin UDMA.
    Piix3,
    /// PIIX4 y compañía: UDMA2, sin el registro 0x54.
    Piix4,
    Ich,
}

/// Portátiles con cable corto: (aparato, subfabricante, subaparato).
const CABLE_CORTO: &[(u16, u16, u16)] = &[
    (0x27df, 0x0005, 0x0280), (0x27df, 0x1025, 0x0102), (0x27df, 0x1025, 0x0110), (0x27df, 0x1028, 0x02b0),
    (0x27df, 0x1043, 0x1267), (0x27df, 0x103c, 0x30a1), (0x27df, 0x103c, 0x361a), (0x27df, 0x1071, 0xd221),
    (0x27df, 0x152d, 0x0778), (0x24ca, 0x1025, 0x0061), (0x24ca, 0x1025, 0x003d), (0x24ca, 0x10cf, 0x11ab),
    (0x266f, 0x1025, 0x0066), (0x2653, 0x1043, 0x82d8), (0x27df, 0x104d, 0x900e),
];

pub struct Intel {
    id: u16,
    familia: Familia,
    ultra: Option<u8>,
    cable_corto: bool,
}

impl Intel {
    pub fn de(c: &Cfg, id: u16) -> Result<Option<Intel>, Fallo> {
        let (familia, ultra) = match id {
            0x7010 => (Familia::Piix3, None),
            0x7111 | 0x7199 | 0x7601 | 0x84ca => (Familia::Piix4, Some(2)),
            0x2421 => (Familia::Ich, Some(2)),
            0x2411 => (Familia::Ich, Some(4)),
            0x244a | 0x244b | 0x248a | 0x248b | 0x24c1 | 0x24ca | 0x24cb | 0x24db | 0x245b | 0x25a2 | 0x266f
            | 0x27df | 0x269e | 0x2850 => (Familia::Ich, Some(5)),
            _ => return Ok(None),
        };
        let (sv, sd) = (c.r16(0x2c)?, c.r16(0x2e)?);
        Ok(Some(Intel { id, familia, ultra, cable_corto: CABLE_CORTO.contains(&(id, sv, sd)) }))
    }

    /// Los tiempos de PIO, que en este chip también son los de MWDMA.
    fn poner_pio(&self, c: &Cfg, p: &Pedido, pio: u8, solo_dma: bool) -> Result<(), Fallo> {
        // (ISP, RTC) por modo PIO.
        const T: [(u16, u16); 5] = [(0, 0), (0, 0), (1, 0), (2, 1), (2, 3)];
        let puesto = &p.puestos[p.aparato & 1];
        let (isp, rtc) = T[usize::from(pio.min(4))];
        let mut control: u16 = 0;
        if pio >= 2 {
            control |= 1;
        }
        if pio > 2 {
            control |= 2;
        }
        if !puesto.atapi {
            control |= 4;
        }
        if solo_dma {
            // El PIO se queda en los tiempos de PIO0.
            control |= 8;
        }
        let maestro = if p.canal == 0 { 0x40 } else { 0x42 };
        let mut d = c.r16(maestro)?;
        if p.aparato == 0 {
            d &= 0xccf0;
            d |= control | isp << 12 | rtc << 8;
        } else {
            d &= 0xff0f;
            d |= control << 4;
            let (quitar, corre) = if p.canal == 0 { (0x0f, 0) } else { (0xf0, 4) };
            c.m8(0x44, quitar, ((isp << 2 | rtc) as u8) << corre)?;
        }
        c.w16(maestro, d | 0x4000)
    }
}

impl Ajuste for Intel {
    fn nombre(&self) -> String {
        format!("Intel {:04x} (PIIX/ICH)", self.id)
    }

    fn habilitado(&self, c: &Cfg, canal: usize) -> Result<bool, Fallo> {
        Ok(c.r8(if canal == 0 { 0x41 } else { 0x43 })? & 0x80 != 0)
    }

    fn palabras_max(&self) -> Option<u8> {
        Some(2)
    }

    fn ultra_max(&self, c: &Cfg, canal: usize, _aparato: usize, puesto: &Puesto) -> Result<Option<u8>, Fallo> {
        let Some(max) = self.ultra else { return Ok(None) };
        if max <= 2 || self.cable_corto {
            return Ok(Some(max));
        }
        // El registro 0x54 dice si el firmware vio un cable de 80 hilos.
        let visto = c.r8(0x54)? & (if canal == 0 { 0x30 } else { 0xc0 }) != 0;
        Ok(Some(if visto && puesto.admite.cable80 { max } else { 2 }))
    }

    fn programar(&mut self, c: &Cfg, p: &Pedido) -> Result<(), Fallo> {
        let puesto = p.puestos[p.aparato & 1];
        self.poner_pio(c, p, puesto.pio, false)?;
        let d = (p.aparato + 2 * p.canal) as u32;
        if self.ultra.is_some() {
            c.m8(0x48, 1 << d, 0)?;
        }
        match puesto.dma {
            Some(ModoDma::Ultra(u)) => {
                let velocidad = u16::from((2 - (u & 1)).min(u));
                c.m16(0x4a, 3 << (4 * d), velocidad << (4 * d))?;
                if self.familia == Familia::Ich {
                    let reloj: u16 = if u == 5 { 0x1000 } else { u16::from(u > 2) };
                    c.m16(0x54, 0x1001 << d, reloj << d)?;
                }
                c.m8(0x48, 0, 1 << d)?;
            }
            Some(ModoDma::Palabras(n)) => {
                let pio = [0u8, 3, 4][usize::from(n.min(2))];
                self.poner_pio(c, p, pio, puesto.pio < pio)?;
            }
            None => {}
        }
        Ok(())
    }
}

/// Los SATA de Intel en modo IDE: puertos que habilita PCS (0x92).
const SATA: &[(u16, u16)] = &[
    (0x24d1, 0x3), (0x24df, 0x3), (0x25a3, 0x3), (0x25b0, 0x3),
    (0x2651, 0xf), (0x2652, 0xf), (0x2680, 0xf), (0x27c0, 0xf), (0x2653, 0x5), (0x27c4, 0x5),
    (0x2820, 0xf), (0x2828, 0xf), (0x292e, 0xf), (0x3a00, 0xf), (0x3a20, 0xf), (0x3b20, 0xf), (0x3b28, 0xf),
    (0x3b2e, 0xf), (0x2920, 0xf), (0x1c00, 0xf), (0x1c01, 0xf), (0x1d00, 0xf), (0x1e00, 0xf), (0x1e01, 0xf),
    (0x8c00, 0xf), (0x8c01, 0xf), (0x9c00, 0xf), (0x9c01, 0xf), (0x1f20, 0xf), (0x1f21, 0xf), (0x8d00, 0xf),
    (0x8d60, 0xf), (0x8c80, 0xf), (0x8c81, 0xf),
    (0x2825, 0x3), (0x2921, 0x3), (0x2926, 0x3), (0x2928, 0x3), (0x292d, 0x3), (0x3a06, 0x3), (0x3a26, 0x3),
    (0x3b21, 0x3), (0x3b26, 0x3), (0x3b2d, 0x3), (0x1c08, 0x3), (0x1c09, 0x3), (0x1d08, 0x3), (0x1e08, 0x3),
    (0x1e09, 0x3), (0x8c08, 0x3), (0x8c09, 0x3), (0x9c08, 0x3), (0x9c09, 0x3), (0x2326, 0x3), (0x1f30, 0x3),
    (0x1f31, 0x3), (0x8d08, 0x3), (0x8d68, 0x3), (0x0f20, 0x3), (0x0f21, 0x3), (0x23a6, 0x3), (0x8c88, 0x3),
    (0x8c89, 0x3), (0x5028, 0x3),
];

pub fn es_sata(id: u16) -> bool {
    SATA.iter().any(|&(a, _)| a == id)
}

pub struct Sata {
    id: u16,
    puertos: u16,
}

impl Sata {
    pub fn de(id: u16) -> Sata {
        Sata { id, puertos: SATA.iter().find(|x| x.0 == id).map_or(0, |x| x.1) }
    }
}

impl Ajuste for Sata {
    fn nombre(&self) -> String {
        format!("SATA de Intel {:04x} en modo IDE", self.id)
    }

    fn iniciar(&mut self, c: &Cfg) -> Result<(), Fallo> {
        let pcs = c.r16(0x92)?;
        if pcs | self.puertos != pcs {
            c.w16(0x92, pcs | self.puertos)?;
            // Los enlaces tardan en subir tras habilitar un puerto.
            controlador::espera::pausa_ms(150);
        }
        Ok(())
    }

    fn ultra_max(&self, _c: &Cfg, _canal: usize, _aparato: usize, _puesto: &Puesto) -> Result<Option<u8>, Fallo> {
        Ok(Some(6))
    }

    fn programar(&mut self, _c: &Cfg, _p: &Pedido) -> Result<(), Fallo> {
        Ok(())
    }
}
