//! SiS: la generación la da el puente, que a veces está escondido dentro de la
//! propia función IDE.

use alloc::format;
use alloc::string::String;

use controlador::Fallo;
use controlador::buses::concesion::Concesion;

use crate::ajuste::{Ajuste, Cfg, Pedido, Puesto};
use crate::tiempos::ModoDma;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Generacion {
    Base,
    Ata33,
    Ata66,
    Ata100Temprano,
    Ata100,
    Ata133,
}

const PUENTES: &[(u16, Generacion)] = &[
    (0x0968, Generacion::Ata133), (0x0966, Generacion::Ata133), (0x0965, Generacion::Ata133),
    (0x0745, Generacion::Ata100), (0x0735, Generacion::Ata100), (0x0733, Generacion::Ata100),
    (0x0635, Generacion::Ata100), (0x0633, Generacion::Ata100),
    (0x0730, Generacion::Ata100Temprano), (0x0550, Generacion::Ata100Temprano),
    (0x0640, Generacion::Ata66), (0x0630, Generacion::Ata66), (0x0620, Generacion::Ata66),
    (0x0540, Generacion::Ata66), (0x0530, Generacion::Ata66),
    (0x5600, Generacion::Ata33), (0x5598, Generacion::Ata33), (0x5597, Generacion::Ata33),
    (0x5591, Generacion::Ata33), (0x5582, Generacion::Ata33), (0x5581, Generacion::Ata33),
    (0x5596, Generacion::Base), (0x5571, Generacion::Base), (0x5517, Generacion::Base), (0x5511, Generacion::Base),
];

/// Portátiles con cable corto: (subfabricante, subaparato).
const CABLE_CORTO: &[(u16, u16)] = &[(0x1043, 0x1107), (0x1734, 0x105f), (0x1071, 0x8640)];

pub struct Sis {
    generacion: Generacion,
}

impl Sis {
    pub fn de(id: u16, concesion: Option<&dyn Concesion>) -> Result<Option<Sis>, Fallo> {
        if id == 0x5518 || id == 0x0180 || id == 0x1180 {
            return Ok(Some(Sis { generacion: Generacion::Ata133 }));
        }
        if id != 0x5513 {
            return Ok(None);
        }
        let Some(c) = concesion else { return Ok(None) };
        for &(puente, generacion) in PUENTES {
            if c.hay_pci(0x1039, puente)? {
                return Ok(Some(Sis { generacion }));
            }
        }
        Ok(None)
    }

    /// Dónde están los tiempos en los de ATA133.
    fn base133(c: &Cfg, canal: usize, aparato: usize) -> Result<u32, Fallo> {
        let base = if c.r32(0x54)? & 0x4000_0000 != 0 { 0x70 } else { 0x40 };
        Ok(base + 8 * canal as u32 + 4 * aparato as u32)
    }
}

impl Ajuste for Sis {
    fn nombre(&self) -> String {
        format!("SiS ({:?})", self.generacion)
    }

    fn habilitado(&self, c: &Cfg, canal: usize) -> Result<bool, Fallo> {
        Ok(c.r8(0x4a)? & (if canal == 0 { 0x02 } else { 0x04 }) != 0)
    }

    fn iniciar(&mut self, c: &Cfg) -> Result<(), Fallo> {
        c.w8(0x4b, 0)?;
        match self.generacion {
            Generacion::Ata133 => {
                c.m16(0x50, 0x08, 0)?;
                c.m16(0x52, 0x08, 0)
            }
            Generacion::Ata100 => {
                c.w8(0x0d, 0x80)?;
                c.m8(0x49, 0, 0x01)
            }
            Generacion::Ata66 | Generacion::Ata100Temprano => {
                c.w8(0x0d, 0x80)?;
                c.m8(0x52, 0, 0x04)
            }
            Generacion::Base | Generacion::Ata33 => c.m8(0x52, 0, 0x08),
        }
    }

    fn ultra_max(&self, c: &Cfg, canal: usize, _aparato: usize, puesto: &Puesto) -> Result<Option<u8>, Fallo> {
        let mut max = match self.generacion {
            Generacion::Base => return Ok(None),
            Generacion::Ata33 => return Ok(Some(2)),
            Generacion::Ata66 => 4,
            Generacion::Ata100Temprano | Generacion::Ata100 => 5,
            Generacion::Ata133 => 6,
        };
        let corto = CABLE_CORTO.contains(&(c.r16(0x2c)?, c.r16(0x2e)?));
        let cuarenta = if self.generacion == Generacion::Ata133 {
            c.r16(0x50 + 2 * canal as u32)? & 0x8000 != 0
        } else {
            (c.r8(0x48)? >> canal) & 0x10 != 0
        };
        if !corto && (cuarenta || !puesto.admite.cable80) {
            max = 2;
        }
        Ok(Some(max))
    }

    fn programar(&mut self, c: &Cfg, p: &Pedido) -> Result<(), Fallo> {
        let puesto = &p.puestos[p.aparato & 1];
        let pio = usize::from(puesto.pio.min(4));
        // El FIFO, solo para discos.
        let mascara = 0x11u8 << (2 * p.canal) << p.aparato;
        c.m8(0x4b, mascara, if puesto.atapi { 0 } else { mascara })?;
        let viejo = 0x40 + 4 * p.canal as u32 + 2 * p.aparato as u32;
        match self.generacion {
            Generacion::Base | Generacion::Ata33 | Generacion::Ata66 => {
                c.m8(viejo, 0x0f, [0, 7, 4, 3, 1][pio])?;
                c.m8(viejo + 1, 0x07, [0, 6, 4, 3, 3][pio])?;
            }
            Generacion::Ata100Temprano | Generacion::Ata100 => c.w8(viejo, [0x00, 0x67, 0x44, 0x33, 0x31][pio])?,
            Generacion::Ata133 => {
                const T133: [u32; 5] = [0x2826_9000, 0x0c26_6000, 0x0426_3000, 0x0c0a_3000, 0x0509_3000];
                const T100: [u32; 5] = [0x1e1c_6000, 0x091c_4000, 0x031c_2000, 0x0907_2000, 0x0406_2000];
                let d = Sis::base133(c, p.canal, p.aparato)?;
                let t = c.r32(d)? & 0xc0c0_0fff;
                c.w32(d, t | if t & 0x08 != 0 { T133[pio] } else { T100[pio] })?;
            }
        }
        let Some(modo) = puesto.dma else { return Ok(()) };
        match (self.generacion, modo) {
            (Generacion::Base | Generacion::Ata33, ModoDma::Palabras(n)) | (Generacion::Ata66 | Generacion::Ata100Temprano, ModoDma::Palabras(n)) => {
                c.m16(viejo, 0x870f, [0x008, 0x302, 0x301][usize::from(n.min(2))])
            }
            (Generacion::Base | Generacion::Ata33, ModoDma::Ultra(n)) => c.m16(viejo, 0x6000, [0xe000, 0xc000, 0xa000][usize::from(n.min(2))]),
            (Generacion::Ata66 | Generacion::Ata100Temprano, ModoDma::Ultra(n)) => {
                c.m16(viejo, 0xf000, [0xf000, 0xd000, 0xb000, 0xa000, 0x9000, 0x8000][usize::from(n.min(5))])
            }
            // En ATA100, MWDMA usa los tiempos de PIO.
            (Generacion::Ata100, ModoDma::Palabras(_)) => Ok(()),
            (Generacion::Ata100, ModoDma::Ultra(n)) => c.m8(viejo + 1, 0x8f, [0x8b, 0x87, 0x85, 0x83, 0x82, 0x81][usize::from(n.min(5))]),
            (Generacion::Ata133, modo) => {
                let d = Sis::base133(c, p.canal, p.aparato)?;
                let mut t = c.r32(d)?;
                match modo {
                    ModoDma::Palabras(n) => {
                        let n = usize::from(n.min(2));
                        t &= 0xc0c0_0fff & !0x04;
                        t |= if t & 0x08 != 0 {
                            [0x221c_6000, 0x0c0a_3000, 0x0509_3000][n]
                        } else {
                            [0x1915_4000, 0x0607_2000, 0x0406_2000][n]
                        };
                    }
                    ModoDma::Ultra(n) => {
                        let n = usize::from(n.min(6));
                        t &= !0x0ff0;
                        t |= 0x04;
                        t |= if t & 0x08 != 0 {
                            [0x9f0, 0x6a0, 0x470, 0x250, 0x230, 0x220, 0x210][n]
                        } else {
                            [0x6b0, 0x470, 0x350, 0x140, 0x120, 0x110, 0x000][n]
                        };
                    }
                }
                c.w32(d, t)
            }
        }
    }
}
