//! Los registros de un chip Atheros. Por PCI son memoria; por USB cada acceso
//! es un intercambio con el firmware y puede fallar: el primer fallo se guarda y
//! quien maneja el chip lo mira al terminar cada operación (`comprobar`).

use alloc::boxed::Box;
use alloc::format;

use controlador::{Causa, Fallo};
use controlador::espera;
use controlador::pci::Registros;

pub trait Bus: Send {
    fn leer(&mut self, reg: u32) -> u32;
    fn escribir(&mut self, reg: u32, valor: u32);
    /// Las escrituras hasta `soltar` pueden mandarse juntas (USB).
    fn agrupar(&mut self) {}
    fn soltar(&mut self) {}
    /// El primer acceso que falló desde la última vez.
    fn fallo(&mut self) -> Option<Fallo> {
        None
    }
}

/// Registros mapeados de un aparato PCI.
pub struct Pci(pub Registros);

impl Bus for Pci {
    fn leer(&mut self, reg: u32) -> u32 {
        let d = reg as usize;
        if d % 4 != 0 || d.saturating_add(4) > self.0.largo() {
            return u32::MAX;
        }
        self.0.leer32(d)
    }

    fn escribir(&mut self, reg: u32, valor: u32) {
        let d = reg as usize;
        if d % 4 == 0 && d.saturating_add(4) <= self.0.largo() {
            self.0.escribir32(d, valor);
        }
    }
}

pub struct Regs {
    bus: Box<dyn Bus>,
}

impl Regs {
    pub fn nuevo(bus: Box<dyn Bus>) -> Regs {
        Regs { bus }
    }

    #[inline]
    pub fn leer(&mut self, reg: u32) -> u32 {
        self.bus.leer(reg)
    }

    #[inline]
    pub fn escribir(&mut self, reg: u32, valor: u32) {
        self.bus.escribir(reg, valor)
    }

    pub fn cambiar(&mut self, reg: u32, quitar: u32, poner: u32) {
        let v = self.leer(reg);
        self.escribir(reg, v & !quitar | poner);
    }

    pub fn poner(&mut self, reg: u32, bits: u32) {
        self.cambiar(reg, 0, bits);
    }

    pub fn quitar(&mut self, reg: u32, bits: u32) {
        self.cambiar(reg, bits, 0);
    }

    /// El campo `mascara` de `reg`, ya desplazado.
    pub fn campo(&mut self, reg: u32, mascara: u32) -> u32 {
        campo(self.leer(reg), mascara)
    }

    pub fn fijar_campo(&mut self, reg: u32, mascara: u32, valor: u32) {
        self.cambiar(reg, mascara, sm(valor, mascara));
    }

    pub fn agrupar(&mut self) {
        self.bus.agrupar();
    }

    pub fn soltar(&mut self) {
        self.bus.soltar();
    }

    pub fn pausa_us(&mut self, us: u64) {
        self.bus.soltar();
        espera::pausa_us(us);
    }

    /// Espera a que `reg & mascara == valor`.
    pub fn esperar(&mut self, que: &str, reg: u32, mascara: u32, valor: u32, plazo_us: u64) -> Result<(), Fallo> {
        let mut ultimo = 0;
        let listo = espera::hasta(plazo_us, || {
            ultimo = self.bus.leer(reg);
            ultimo & mascara == valor
        });
        self.comprobar()?;
        if listo {
            return Ok(());
        }
        Err(Fallo::nuevo(Causa::PlazoVencido, format!(
            "{}: el registro {:#06x} quedó en {:#010x} y se esperaba {:#010x} en {:#010x} tras {} us",
            que, reg, ultimo, valor, mascara, plazo_us
        )))
    }

    pub fn comprobar(&mut self) -> Result<(), Fallo> {
        match self.bus.fallo() {
            Some(f) => Err(f),
            None => Ok(()),
        }
    }
}

/// `valor` colocado en el campo de `mascara`.
#[inline]
pub const fn sm(valor: u32, mascara: u32) -> u32 {
    if mascara == 0 { 0 } else { (valor << mascara.trailing_zeros()) & mascara }
}

#[inline]
pub const fn campo(registro: u32, mascara: u32) -> u32 {
    if mascara == 0 { 0 } else { (registro & mascara) >> mascara.trailing_zeros() }
}
