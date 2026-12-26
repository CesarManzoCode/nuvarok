//! AMD 7401 a 8111, CS5536 y los nForce de NVIDIA: el mismo juego de registros,
//! en 0x40 (AMD) o 0x50 (NVIDIA).

use alloc::format;
use alloc::string::String;

use controlador::Fallo;

use crate::ajuste::{Ajuste, Cfg, Pedido, Puesto};
use crate::tiempos::{ModoDma, Tiempos};

/// Reloj del bus PCI: 33,333 MHz, en picosegundos por ciclo.
const RELOJ: u32 = 30_000;
/// Ciclos de UDMA a la forma que lleva el registro.
const A_UDMA: [u8; 16] = [6, 6, 5, 4, 0, 1, 1, 2, 2, 3, 3, 3, 3, 3, 3, 7];

pub struct Amd {
    id: u16,
    nvidia: bool,
    base: u32,
    ultra: u8,
    /// Múltiplo del reloj de UDMA: 1 (33), 2 (66), 3 (100) o 4 (133).
    multiplo: u8,
    /// UDMA que dejó el firmware (registro base+0x20).
    del_firmware: u32,
}

impl Amd {
    pub fn de(c: &Cfg, fabricante: u16, id: u16) -> Result<Option<Amd>, Fallo> {
        let nvidia = fabricante == 0x10de;
        let (ultra, multiplo) = match (fabricante, id) {
            (0x1022, 0x7401) => (2, 1),
            (0x1022, 0x7409) => (4, 2),
            (0x1022, 0x7411 | 0x7441 | 0x2092 | 0x209a) => (5, 3),
            // La placa Serenade de AMD no llega a UDMA133.
            (0x1022, 0x7469) => (if c.r16(0x2c)? == 0x1022 && c.r16(0x2e)? == 0x36c0 { 5 } else { 6 }, 4),
            (0x10de, 0x01bc) => (5, 3),
            (0x10de, 0x0065 | 0x0085 | 0x00d5 | 0x00e5 | 0x0053 | 0x0035 | 0x0265 | 0x036e | 0x03ec | 0x0448 | 0x0560 | 0x056c | 0x0759) => (6, 4),
            _ => return Ok(None),
        };
        let base = if nvidia { 0x50 } else { 0x40 };
        let del_firmware = if nvidia { c.r32(base + 0x10)? } else { 0 };
        Ok(Some(Amd { id, nvidia, base, ultra, multiplo, del_firmware }))
    }

    fn tiempos(&self, puesto: &Puesto, dma: bool) -> Tiempos {
        let ut = if self.multiplo >= 2 { RELOJ / 2 } else { RELOJ };
        match puesto.dma {
            Some(m) if dma => puesto.admite.tiempos_dma(m, puesto.pio),
            _ => puesto.admite.tiempos_pio(puesto.pio),
        }
        .en_relojes(RELOJ, ut)
    }
}

impl Ajuste for Amd {
    fn nombre(&self) -> String {
        format!("{} {:04x}", if self.nvidia { "nForce" } else { "AMD" }, self.id)
    }

    fn habilitado(&self, c: &Cfg, canal: usize) -> Result<bool, Fallo> {
        Ok(c.r8(self.base)? & (if canal == 0 { 0x02 } else { 0x01 }) != 0)
    }

    fn iniciar(&mut self, c: &Cfg) -> Result<(), Fallo> {
        if !self.nvidia {
            c.m8(0x41, 0xf0, 0)?;
        }
        Ok(())
    }

    fn ultra_max(&self, c: &Cfg, canal: usize, aparato: usize, puesto: &Puesto) -> Result<Option<u8>, Fallo> {
        let mut max = self.ultra;
        if self.nvidia {
            // Su detección de cable no vale: se limita a lo que puso el firmware,
            // sin bajar nunca de UDMA2.
            let byte = (self.del_firmware >> (if canal == 0 { 16 } else { 0 }) >> (if aparato == 0 { 8 } else { 0 })) as u8;
            let firmware = if byte & 0xc0 == 0xc0 { [2, 1, 0, 0, 3, 4, 5, 6][usize::from(byte & 7)] } else { 0 };
            max = max.min(firmware.max(2));
        } else if max > 2 && c.r8(0x42)? & (if canal == 0 { 0x03 } else { 0x0c }) == 0 {
            max = 2;
        }
        if max > 2 && !puesto.admite.cable80 {
            max = 2;
        }
        Ok(Some(max))
    }

    fn programar(&mut self, c: &Cfg, p: &Pedido) -> Result<(), Fallo> {
        let puesto = &p.puestos[p.aparato & 1];
        let otro = &p.puestos[(p.aparato ^ 1) & 1];
        let dn = (p.canal * 2 + p.aparato) as u32;
        // El FIFO no admite aparatos de paquete; el del 7411 está roto.
        let bits: u8 = if p.canal == 0 { 0xc0 } else { 0x30 };
        let fifo = if self.id == 0x7411 || p.puestos.iter().any(|x| x.hay && x.atapi) { 0 } else { bits };
        if !self.nvidia {
            c.m8(0x41, bits, fifo)?;
        }
        let ultimo = self.tiempos(puesto, true);
        let mut t = ultimo;
        if otro.hay {
            if otro.dma.is_some() {
                t.juntar8(&self.tiempos(otro, true));
            }
            t.juntar8(&self.tiempos(otro, false));
        }
        let lim = |v: u32, min: u32, max: u32| v.clamp(min, max) as u8;
        let corre = (3 - dn) << 1;
        c.m8(self.base + 0x0c, 3 << corre, (lim(t.preparacion, 1, 4) - 1) << corre)?;
        c.w8(self.base + 0x0e + (1 - (dn >> 1)), (lim(t.activo8, 1, 16) - 1) << 4 | (lim(t.recupera8, 1, 16) - 1))?;
        c.w8(self.base + 0x08 + (3 - dn), (lim(t.activo, 1, 16) - 1) << 4 | (lim(t.recupera, 1, 16) - 1))?;
        let udma = match puesto.dma {
            Some(ModoDma::Ultra(5)) => 1,
            Some(ModoDma::Ultra(6)) => 15,
            Some(ModoDma::Ultra(_)) => t.udma,
            _ => return Ok(()),
        };
        if udma != 0 {
            let v = match self.multiplo {
                1 => 0xc0 | (lim(udma, 2, 5) - 2),
                2 => 0xc0 | A_UDMA[usize::from(lim(udma, 2, 10))],
                3 => 0xc0 | A_UDMA[usize::from(lim(udma, 1, 10))],
                _ => 0xc0 | A_UDMA[usize::from(lim(udma, 1, 15))],
            };
            c.w8(self.base + 0x10 + (3 - dn), v)?;
        }
        Ok(())
    }
}
