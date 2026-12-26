//! Lo que cada chip IDE necesita que se le diga en su configuración PCI.

use alloc::format;
use alloc::string::String;

use biblioteca::Aparato;
use controlador::buses::concesion::Concesion;
use controlador::pci::Capacidades;
use controlador::Fallo;

use crate::tiempos::{Admite, ModoDma};

/// La configuración PCI de la función IDE.
pub struct Cfg<'a>(pub &'a Aparato);

impl Cfg<'_> {
    pub fn r8(&self, d: u32) -> Result<u8, Fallo> {
        Capacidades::de(self.0).leer8(d)
    }
    pub fn r16(&self, d: u32) -> Result<u16, Fallo> {
        Capacidades::de(self.0).leer16(d)
    }
    pub fn r32(&self, d: u32) -> Result<u32, Fallo> {
        Capacidades::de(self.0).leer32(d)
    }
    pub fn w8(&self, d: u32, v: u8) -> Result<(), Fallo> {
        Capacidades::de(self.0).escribir8(d, v)
    }
    pub fn w16(&self, d: u32, v: u16) -> Result<(), Fallo> {
        Capacidades::de(self.0).escribir16(d, v)
    }
    pub fn w32(&self, d: u32, v: u32) -> Result<(), Fallo> {
        Capacidades::de(self.0).escribir32(d, v)
    }
    pub fn m8(&self, d: u32, quitar: u8, poner: u8) -> Result<(), Fallo> {
        self.w8(d, self.r8(d)? & !quitar | poner)
    }
    pub fn m16(&self, d: u32, quitar: u16, poner: u16) -> Result<(), Fallo> {
        self.w16(d, self.r16(d)? & !quitar | poner)
    }
    pub fn m32(&self, d: u32, quitar: u32, poner: u32) -> Result<(), Fallo> {
        self.w32(d, self.r32(d)? & !quitar | poner)
    }
}

/// Lo que se sabe de un aparato del canal.
#[derive(Clone, Copy, Debug, Default)]
pub struct Puesto {
    pub hay: bool,
    pub atapi: bool,
    pub admite: Admite,
    pub pio: u8,
    pub dma: Option<ModoDma>,
}

/// Lo que se le programa a un aparato: canal 0 o 1, aparato 0 o 1.
pub struct Pedido<'a> {
    pub canal: usize,
    pub aparato: usize,
    /// El aparato y su compañero, ya con sus modos elegidos.
    pub puestos: &'a [Puesto; 2],
}

pub trait Ajuste: Send {
    fn nombre(&self) -> String;
    /// Si el firmware dejó habilitado el canal.
    fn habilitado(&self, _c: &Cfg, _canal: usize) -> Result<bool, Fallo> {
        Ok(true)
    }
    /// Una vez al tomar el chip y al reanudar.
    fn iniciar(&mut self, _c: &Cfg) -> Result<(), Fallo> {
        Ok(())
    }
    /// `false` si no se saben sus tiempos: se deja lo que programó el firmware y
    /// no se cambia el modo del disco.
    fn programa(&self) -> bool {
        true
    }
    fn pio_max(&self) -> u8 {
        4
    }
    fn palabras_max(&self) -> Option<u8> {
        Some(2)
    }
    /// El mayor UDMA con este aparato y su cable.
    fn ultra_max(&self, c: &Cfg, canal: usize, aparato: usize, puesto: &Puesto) -> Result<Option<u8>, Fallo>;
    fn programar(&mut self, c: &Cfg, p: &Pedido) -> Result<(), Fallo>;
    /// Antes y después de cada transferencia con DMA.
    fn alrededor_de_dma(&mut self, _c: &Cfg, _canal: usize, _aparato: usize, _puesto: &Puesto, _antes: bool) -> Result<(), Fallo> {
        Ok(())
    }
}

/// Un chip del que no se saben los tiempos (o un SATA que no los usa).
pub struct DelFirmware {
    pub sata: bool,
}

impl Ajuste for DelFirmware {
    fn nombre(&self) -> String {
        if self.sata { String::from("SATA presentado como IDE") } else { String::from("IDE genérico: tiempos del firmware") }
    }
    fn programa(&self) -> bool {
        // En SATA solo se le dice el modo al disco: el chip no tiene tiempos.
        self.sata
    }
    fn ultra_max(&self, _c: &Cfg, _canal: usize, _aparato: usize, _puesto: &Puesto) -> Result<Option<u8>, Fallo> {
        Ok(Some(6))
    }
    fn programar(&mut self, _c: &Cfg, _p: &Pedido) -> Result<(), Fallo> {
        Ok(())
    }
}

/// El que corresponde al chip. `concesion` sirve para mirar el puente vecino.
pub fn para(c: &Cfg, fabricante: u16, aparato: u16, concesion: Option<&dyn Concesion>) -> Result<alloc::boxed::Box<dyn Ajuste>, Fallo> {
    use alloc::boxed::Box;
    let generico = || -> Box<dyn Ajuste> { Box::new(DelFirmware { sata: false }) };
    let a: Box<dyn Ajuste> = match fabricante {
        0x8086 if crate::intel::es_sata(aparato) => Box::new(crate::intel::Sata::de(aparato)),
        0x8086 => match crate::intel::Intel::de(c, aparato)? {
            Some(i) => Box::new(i),
            None => generico(),
        },
        0x1022 | 0x10de => match crate::amd::Amd::de(c, fabricante, aparato)? {
            Some(a) => Box::new(a),
            None => match crate::ati::Ati::de(fabricante, aparato) {
                Some(a) => Box::new(a),
                None => generico(),
            },
        },
        0x1002 => match crate::ati::Ati::de(fabricante, aparato) {
            Some(a) => Box::new(a),
            None => generico(),
        },
        0x1106 => match crate::via::Via::de(aparato, concesion)? {
            Some(v) => Box::new(v),
            None => generico(),
        },
        0x1039 => match crate::sis::Sis::de(aparato, concesion)? {
            Some(s) => Box::new(s),
            None => generico(),
        },
        0x10b9 if aparato == 0x5229 => Box::new(crate::ali::Ali::de(c)?),
        _ => generico(),
    };
    Ok(a)
}

/// Lo que se cuenta del modo elegido.
pub fn texto(canal: usize, aparato: usize, p: &Puesto) -> String {
    let dma = match p.dma {
        Some(ModoDma::Ultra(n)) => format!("UDMA{}", n),
        Some(ModoDma::Palabras(n)) => format!("MWDMA{}", n),
        None => String::from("sin DMA"),
    };
    format!("canal {} aparato {}: PIO{} y {}", canal, aparato, p.pio, dma)
}
