//! VIA: los tiempos los da el IDE, pero cuánto UDMA admite lo dice el puente
//! sur que tiene al lado.

use alloc::format;
use alloc::string::String;

use controlador::Fallo;
use controlador::buses::concesion::Concesion;

use crate::ajuste::{Ajuste, Cfg, Pedido, Puesto};
use crate::tiempos::{ModoDma, Tiempos};

const RELOJ: u32 = 30_000;

const MAL_PREPARACION: u8 = 1;
const PONER_FIFO: u8 = 2;
const MAL_RELOJ66: u8 = 4;
const SIN_HABILITACION: u8 = 8;

/// (puente, UDMA máximo, rarezas). Donde la revisión del puente cambia el dato
/// y no se puede leer, va la fila más prudente.
const PUENTES: &[(u16, Option<u8>, u8)] = &[
    (0x8409, Some(6), MAL_PREPARACION), (0x8353, Some(6), MAL_PREPARACION), (0x3402, Some(6), MAL_PREPARACION),
    (0x3372, Some(6), MAL_PREPARACION), (0x3287, Some(6), MAL_PREPARACION), (0x8324, Some(6), MAL_PREPARACION),
    (0x3337, Some(6), MAL_PREPARACION), (0x3227, Some(6), MAL_PREPARACION), (0x3177, Some(6), MAL_PREPARACION),
    (0x3147, Some(6), MAL_PREPARACION), (0x3109, Some(5), 0), (0x3074, Some(5), 0), (0x8231, Some(5), 0),
    (0x0686, Some(2), MAL_RELOJ66), (0x0596, Some(2), MAL_RELOJ66), (0x0586, None, PONER_FIFO), (0x0576, None, PONER_FIFO),
];

pub struct Via {
    puente: u16,
    ultra: Option<u8>,
    rarezas: u8,
}

impl Via {
    /// `None` si no se puede saber qué puente tiene: se deja lo del firmware.
    pub fn de(id: u16, concesion: Option<&dyn Concesion>) -> Result<Option<Via>, Fallo> {
        // El VT6415 y el VT6410 son ellos mismos el puente.
        if id == 0x0415 || id == 0x3164 {
            return Ok(Some(Via { puente: id, ultra: Some(6), rarezas: MAL_PREPARACION | SIN_HABILITACION }));
        }
        if !matches!(id, 0x0571 | 0x0581 | 0x1571 | 0x5324 | 0xc409 | 0x9001) {
            return Ok(None);
        }
        let Some(c) = concesion else { return Ok(None) };
        for &(puente, ultra, rarezas) in PUENTES {
            if c.hay_pci(0x1106, puente)? {
                return Ok(Some(Via { puente, ultra, rarezas }));
            }
        }
        Ok(None)
    }

    fn reloj_udma(&self) -> u32 {
        match self.ultra {
            Some(4) => RELOJ / 2,
            Some(5) => RELOJ / 3,
            Some(6) => RELOJ / 4,
            _ => RELOJ,
        }
    }

    fn tiempos(&self, puesto: &Puesto, dma: bool) -> Tiempos {
        match puesto.dma {
            Some(m) if dma => puesto.admite.tiempos_dma(m, puesto.pio),
            _ => puesto.admite.tiempos_pio(puesto.pio),
        }
        .en_relojes(RELOJ, self.reloj_udma())
    }
}

impl Ajuste for Via {
    fn nombre(&self) -> String {
        format!("VIA con puente {:04x}", self.puente)
    }

    fn habilitado(&self, c: &Cfg, canal: usize) -> Result<bool, Fallo> {
        Ok(self.rarezas & SIN_HABILITACION != 0 || c.r8(0x40)? & (if canal == 0 { 0x02 } else { 0x01 }) != 0)
    }

    fn iniciar(&mut self, c: &Cfg) -> Result<(), Fallo> {
        if self.rarezas & PONER_FIFO != 0 {
            let habilitados = c.r8(0x40)? & 3;
            let fifo = c.r8(0x43)? & 0x9f;
            c.w8(0x43, fifo | [0x00, 0x60, 0x00, 0x20][usize::from(habilitados)])?;
        }
        // El reloj de 66 MHz para UDMA4.
        if self.ultra == Some(4) {
            c.m32(0x50, 0, 0x0008_0008)?;
        } else if self.rarezas & MAL_RELOJ66 != 0 {
            c.m32(0x50, 0x0008_0008, 0)?;
        }
        Ok(())
    }

    fn ultra_max(&self, c: &Cfg, canal: usize, _aparato: usize, puesto: &Puesto) -> Result<Option<u8>, Fallo> {
        let Some(mut max) = self.ultra else { return Ok(None) };
        if max >= 5 && c.r32(0x50)? & (0x1010_0000u32 >> (16 * canal)) == 0 {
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
        let desde = (3 - 2 * p.canal - p.aparato) as u32;
        let mut t = self.tiempos(puesto, true);
        if otro.hay {
            t.juntar8(&self.tiempos(otro, false));
        }
        let lim = |v: u32, min: u32, max: u32| v.clamp(min, max) as u8;
        if self.rarezas & MAL_PREPARACION == 0 {
            c.m8(0x4c, 3 << (2 * desde), (lim(t.preparacion, 1, 4) - 1) << (2 * desde))?;
        }
        c.w8(0x4f - p.canal as u32, (lim(t.activo8, 1, 16) - 1) << 4 | (lim(t.recupera8, 1, 16) - 1))?;
        c.w8(0x48 + desde, (lim(t.activo, 1, 16) - 1) << 4 | (lim(t.recupera, 1, 16) - 1))?;
        let Some(max) = self.ultra else { return Ok(()) };
        let udma = if matches!(puesto.dma, Some(ModoDma::Ultra(_))) { t.udma } else { 0 };
        let v = match max {
            4 => if udma != 0 { 0xe8 | (lim(udma, 2, 9) - 2) } else { 0x0f },
            5 | 6 => if udma != 0 { 0xe0 | (lim(udma, 2, 9) - 2) } else { 0x07 },
            _ => if udma != 0 { 0xe0 | (lim(udma, 2, 5) - 2) } else { 0x03 },
        };
        let mut antes = c.r8(0x50 + desde)? & !0x20;
        if udma != 0 {
            antes = antes & 0x10 | v;
        }
        c.w8(0x50 + desde, antes)
    }
}
