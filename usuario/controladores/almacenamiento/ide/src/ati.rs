//! ATI IXP (y su heredero en los chipsets de AMD): UDMA5 como mucho.

use alloc::format;
use alloc::string::String;

use controlador::Fallo;

use crate::ajuste::{Ajuste, Cfg, Pedido, Puesto};
use crate::tiempos::ModoDma;

pub struct Ati {
    id: u16,
}

impl Ati {
    pub fn de(fabricante: u16, id: u16) -> Option<Ati> {
        matches!((fabricante, id), (0x1002, 0x4349 | 0x4369 | 0x4376 | 0x438c | 0x439c) | (0x1022, 0x780c)).then_some(Ati { id })
    }

    fn pio(c: &Cfg, p: &Pedido, pio: u8) -> Result<(), Fallo> {
        let dn = 2 * p.canal + p.aparato;
        let corre = 16 * p.canal + 8 * (p.aparato ^ 1);
        c.m16(0x4a, 0x7 << (4 * dn), u16::from(pio) << (4 * dn))?;
        c.m32(0x40, 0xff << corre, u32::from([0x5du8, 0x47, 0x34, 0x22, 0x20][usize::from(pio.min(4))]) << corre)
    }
}

impl Ajuste for Ati {
    fn nombre(&self) -> String {
        format!("ATI/AMD IXP {:04x}", self.id)
    }

    fn habilitado(&self, c: &Cfg, canal: usize) -> Result<bool, Fallo> {
        // El IXP600 solo tiene el primario.
        if self.id == 0x438c && canal == 1 {
            return Ok(false);
        }
        Ok(c.r8(0x48)? & (if canal == 0 { 0x01 } else { 0x08 }) == 0)
    }

    fn ultra_max(&self, c: &Cfg, canal: usize, _aparato: usize, puesto: &Puesto) -> Result<Option<u8>, Fallo> {
        // El cable se deduce de lo que programó el firmware.
        let v = c.r8(0x56 + canal as u32)?;
        let ochenta = (v & 0x07) >= 0x04 || (v & 0x70) >= 0x40;
        Ok(Some(if ochenta && puesto.admite.cable80 { 5 } else { 2 }))
    }

    fn programar(&mut self, c: &Cfg, p: &Pedido) -> Result<(), Fallo> {
        let puesto = &p.puestos[p.aparato & 1];
        let dn = 2 * p.canal + p.aparato;
        Ati::pio(c, p, puesto.pio)?;
        match puesto.dma {
            Some(ModoDma::Ultra(n)) => c.m16(0x56, 0x7 << (4 * dn), u16::from(n) << (4 * dn))?,
            Some(ModoDma::Palabras(n)) => {
                let corre = 16 * p.canal + 8 * (p.aparato ^ 1);
                c.m32(0x44, 0xff << corre, u32::from([0x77u8, 0x21, 0x20][usize::from(n.min(2))]) << corre)?;
                let pio = [0u8, 3, 4][usize::from(n.min(2))];
                if pio != puesto.pio {
                    Ati::pio(c, p, pio)?;
                }
            }
            None => {}
        }
        Ok(())
    }

    fn alrededor_de_dma(&mut self, c: &Cfg, canal: usize, aparato: usize, puesto: &Puesto, antes: bool) -> Result<(), Fallo> {
        let bit = 1u16 << (2 * canal + aparato);
        let poner = if antes && matches!(puesto.dma, Some(ModoDma::Ultra(_))) { bit } else { 0 };
        c.m16(0x54, bit, poner)
    }
}
