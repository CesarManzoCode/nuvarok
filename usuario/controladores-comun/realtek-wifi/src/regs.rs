//! Los registros del MAC por cualquier vía. El primer fallo de acceso queda
//! guardado y se cobra en el siguiente punto de control (`comprobar`), para que
//! las secuencias largas se lean como lo que son sin perder ningún error (D-035).

use alloc::boxed::Box;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};

/// Por qué camino llega el chip.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Via {
    Pcie,
    Usb,
    Sdio,
}

impl Via {
    pub fn texto(self) -> &'static str {
        match self {
            Via::Pcie => "PCIe",
            Via::Usb => "USB",
            Via::Sdio => "SDIO",
        }
    }
}

/// Lo que da cada vía: leer y escribir un registro de 1, 2 o 4 bytes.
pub trait Camino: Send {
    fn via(&self) -> Via;
    fn leer(&mut self, dir: u32, ancho: usize) -> Result<u32, Fallo>;
    fn escribir(&mut self, dir: u32, ancho: usize, valor: u32) -> Result<(), Fallo>;
}

/// El bit más bajo de una máscara: cuánto hay que desplazar un campo.
pub const fn corrimiento(mascara: u32) -> u32 {
    if mascara == 0 { 0 } else { mascara.trailing_zeros() }
}

/// Acceso con el primer fallo recordado. Una lectura que falla da todo unos,
/// como un aparato ausente en PCIe: ninguna espera de «bit apagado» se cumple.
pub struct Regs<T: Camino + ?Sized> {
    pub bus: Box<T>,
    fallo: Option<Fallo>,
}

impl<T: Camino + ?Sized> Regs<T> {
    pub fn nuevo(bus: Box<T>) -> Regs<T> {
        Regs { bus, fallo: None }
    }

    pub fn via(&self) -> Via {
        self.bus.via()
    }

    fn leer(&mut self, d: u32, ancho: usize) -> u32 {
        match self.bus.leer(d, ancho) {
            Ok(v) => v,
            Err(mut f) => {
                if self.fallo.is_none() {
                    f.texto = alloc::format!("al leer el registro {:#06x}: {}", d, f.texto);
                    self.fallo = Some(f);
                }
                u32::MAX
            }
        }
    }

    fn escribir(&mut self, d: u32, ancho: usize, v: u32) {
        if let Err(mut f) = self.bus.escribir(d, ancho, v) {
            if self.fallo.is_none() {
                f.texto = alloc::format!("al escribir {:#x} en el registro {:#06x}: {}", v, d, f.texto);
                self.fallo = Some(f);
            }
        }
    }

    /// El primer fallo desde la última vez, con el paso en que se cobra.
    pub fn comprobar(&mut self, paso: &str) -> Result<(), Fallo> {
        match self.fallo.take() {
            None => Ok(()),
            Some(f) => Err(f.en(paso)),
        }
    }

    pub fn l8(&mut self, d: u32) -> u8 {
        self.leer(d, 1) as u8
    }

    pub fn l16(&mut self, d: u32) -> u16 {
        self.leer(d, 2) as u16
    }

    pub fn l32(&mut self, d: u32) -> u32 {
        self.leer(d, 4)
    }

    pub fn e8(&mut self, d: u32, v: u8) {
        self.escribir(d, 1, u32::from(v));
    }

    pub fn e16(&mut self, d: u32, v: u16) {
        self.escribir(d, 2, u32::from(v));
    }

    pub fn e32(&mut self, d: u32, v: u32) {
        self.escribir(d, 4, v);
    }

    pub fn poner8(&mut self, d: u32, bits: u8) {
        let v = self.l8(d);
        self.e8(d, v | bits);
    }

    pub fn quitar8(&mut self, d: u32, bits: u8) {
        let v = self.l8(d);
        self.e8(d, v & !bits);
    }

    pub fn poner16(&mut self, d: u32, bits: u16) {
        let v = self.l16(d);
        self.e16(d, v | bits);
    }

    pub fn quitar16(&mut self, d: u32, bits: u16) {
        let v = self.l16(d);
        self.e16(d, v & !bits);
    }

    pub fn poner32(&mut self, d: u32, bits: u32) {
        let v = self.l32(d);
        self.e32(d, v | bits);
    }

    pub fn quitar32(&mut self, d: u32, bits: u32) {
        let v = self.l32(d);
        self.e32(d, v & !bits);
    }

    /// El campo `mascara` del registro, ya desplazado.
    pub fn campo32(&mut self, d: u32, mascara: u32) -> u32 {
        (self.l32(d) & mascara) >> corrimiento(mascara)
    }

    /// Escribe `valor` en el campo `mascara`, sin tocar lo demás.
    pub fn poner_campo32(&mut self, d: u32, mascara: u32, valor: u32) {
        if mascara == u32::MAX {
            return self.e32(d, valor);
        }
        let v = self.l32(d);
        self.e32(d, (v & !mascara) | ((valor << corrimiento(mascara)) & mascara));
    }

    /// Lo mismo sobre un byte.
    pub fn poner_campo8(&mut self, d: u32, mascara: u8, valor: u8) {
        let v = self.l8(d);
        self.e8(d, (v & !mascara) | ((valor << corrimiento(u32::from(mascara))) & mascara));
    }

    /// Espera hasta `plazo_us` a que `registro & mascara == esperado`.
    pub fn esperar8(&mut self, que: &str, plazo_us: u64, d: u32, mascara: u8, esperado: u8) -> Result<(), Fallo> {
        let mut ultimo = 0;
        let bien = espera::hasta(plazo_us, || {
            ultimo = self.l8(d);
            self.fallo.is_some() || ultimo & mascara == esperado
        });
        self.comprobar(que)?;
        if bien {
            return Ok(());
        }
        Err(Fallo::nuevo(
            Causa::PlazoVencido,
            alloc::format!("{}: el registro {:#06x} quedó en {:#04x}; se esperaba {:#04x} en {:#04x}", que, d, ultimo, esperado, mascara),
        ))
    }

    pub fn esperar32(&mut self, que: &str, plazo_us: u64, d: u32, mascara: u32, esperado: u32) -> Result<(), Fallo> {
        let mut ultimo = 0;
        let bien = espera::hasta(plazo_us, || {
            ultimo = self.l32(d);
            self.fallo.is_some() || ultimo & mascara == esperado
        });
        self.comprobar(que)?;
        if bien {
            return Ok(());
        }
        Err(Fallo::nuevo(
            Causa::PlazoVencido,
            alloc::format!("{}: el registro {:#06x} quedó en {:#010x}; se esperaba {:#x} en {:#x}", que, d, ultimo, esperado, mascara),
        ))
    }
}
