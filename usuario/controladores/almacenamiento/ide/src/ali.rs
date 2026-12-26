//! ALi M5229: lo que admite lo dice su propia revisión.

use alloc::format;
use alloc::string::String;

use controlador::Fallo;

use crate::ajuste::{Ajuste, Cfg, Pedido, Puesto};
use crate::tiempos::{ModoDma, Tiempos};

const RELOJ: u32 = 30_000;

pub struct Ali {
    revision: u8,
}

impl Ali {
    pub fn de(c: &Cfg) -> Result<Ali, Fallo> {
        Ok(Ali { revision: c.r8(0x08)? })
    }

    fn tiempos(puesto: &Puesto, dma: bool) -> Tiempos {
        match puesto.dma {
            Some(m) if dma => puesto.admite.tiempos_dma(m, puesto.pio),
            _ => puesto.admite.tiempos_pio(puesto.pio),
        }
        .en_relojes(RELOJ, RELOJ)
    }

    /// El FIFO de un aparato: 0 en ATAPI, 5 para PIO, 8 para DMA.
    fn fifo(c: &Cfg, p: &Pedido, valor: u8) -> Result<(), Fallo> {
        let corre = 4 * p.aparato;
        c.m8(0x54 + p.canal as u32, 0x0f << corre, valor << corre)
    }
}

impl Ajuste for Ali {
    fn nombre(&self) -> String {
        format!("ALi M5229 rev {:#04x}", self.revision)
    }

    fn iniciar(&mut self, c: &Cfg) -> Result<(), Fallo> {
        let r = self.revision;
        if r <= 0x20 {
            return c.m8(0x53, 0, 0x03);
        }
        c.m8(0x4a, 0, 0x20)?;
        let mut v = c.r8(0x4b)?;
        if r < 0xc2 {
            v &= 0x7f;
        } else {
            v |= 0x01;
        }
        c.w8(0x4b, v | 0x08)?;
        c.m8(0x53, 0, if r >= 0xc7 { 0x03 } else { 0x01 })
    }

    fn palabras_max(&self) -> Option<u8> {
        (self.revision >= 0x20).then_some(2)
    }

    fn ultra_max(&self, c: &Cfg, canal: usize, _aparato: usize, puesto: &Puesto) -> Result<Option<u8>, Fallo> {
        let mut max = match self.revision {
            // Antes de la C2 el UDMA depende del puente, que no se puede mirar.
            0..0xc2 => return Ok(None),
            0xc2 | 0xc3 => 4,
            0xc4 => 5,
            _ => 6,
        };
        if max > 2 && (c.r8(0x4a)? & 1 << canal != 0 || !puesto.admite.cable80) {
            max = 2;
        }
        Ok(Some(max))
    }

    fn programar(&mut self, c: &Cfg, p: &Pedido) -> Result<(), Fallo> {
        let puesto = &p.puestos[p.aparato & 1];
        let otro = &p.puestos[(p.aparato ^ 1) & 1];
        let canal = p.canal as u32;
        let corre = 4 * p.aparato;
        let ultra = match puesto.dma {
            Some(ModoDma::Ultra(n)) => Some([0x0c, 0x0b, 0x0a, 0x09, 0x08, 0x0f, 0x0d][usize::from(n.min(6))]),
            _ => None,
        };
        if puesto.atapi {
            Ali::fifo(c, p, 0)?;
        }
        // Con UDMA los tiempos de órdenes son los de PIO; con MWDMA, los suyos.
        let mut t = Ali::tiempos(puesto, ultra.is_none());
        if otro.hay {
            let o = Ali::tiempos(otro, false);
            t.juntar8(&o);
            t.preparacion = t.preparacion.max(o.preparacion);
        }
        let lim = |v: u32, min: u32, max: u32| v.clamp(min, max) as u8;
        c.w8(0x58 + 4 * canal, lim(t.preparacion, 1, 8) & 7)?;
        c.w8(0x59 + 4 * canal, (lim(t.activo8, 1, 8) & 7) << 4 | (lim(t.recupera8, 1, 16) & 15))?;
        c.w8(0x5a + 4 * canal + p.aparato as u32, (lim(t.activo, 1, 8) & 7) << 4 | (lim(t.recupera, 1, 16) & 15))?;
        c.m8(0x56 + canal, 0x0f << corre, ultra.unwrap_or(0) << corre)?;
        if matches!(puesto.dma, Some(ModoDma::Ultra(n)) if n >= 3) {
            c.m8(0x4b, 0, 1)?;
        }
        if !puesto.atapi {
            Ali::fifo(c, p, if puesto.dma.is_some() { 0x08 } else { 0x05 })?;
        }
        Ok(())
    }
}
