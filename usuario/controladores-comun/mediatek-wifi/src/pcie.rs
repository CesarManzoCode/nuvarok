//! El chip por PCIe: su BAR 0 y las ventanas por las que se llega a lo que
//! queda fuera de él.

use alloc::string::String;

use biblioteca::Aparato;
use controlador::pci::{Capacidades, Registros};
use controlador::{Con, Fallo};

use crate::registros::Bus;

/// Cómo se traduce una dirección del chip a un desplazamiento del BAR. Puede
/// reprogramar antes la ventana móvil.
pub type Traductor = fn(&Registros, u32) -> Option<usize>;

pub struct Pcie {
    pub regs: Registros,
    pub aparato: Aparato,
    traducir: Traductor,
    perdido: bool,
    /// La primera dirección que no se pudo traducir.
    mala: Option<u32>,
}

impl Pcie {
    /// Enciende el aparato (D0 y bus maestro) y mapea su BAR 0.
    pub fn abrir(aparato: Aparato, minimo: usize, traducir: Traductor) -> Result<Pcie, Fallo> {
        Capacidades::de(&aparato).despertar().con("poner el chip en D0")?;
        aparato.bus_maestro(true).map_err(|e| Fallo::sistema("habilitar el bus maestro", e))?;
        let regs = Registros::bar(&aparato, 0, minimo)?;
        Ok(Pcie { regs, aparato, traducir, perdido: false, mala: None })
    }

    /// Fabricante y aparato PCI, y su revisión.
    pub fn identidad(&self) -> Result<(u16, u16, u8), Fallo> {
        let ids = self.aparato.config_leer(0, 4).map_err(|e| Fallo::sistema("leer los identificadores del aparato", e))? as u32;
        let rev = self.aparato.config_leer(8, 1).map_err(|e| Fallo::sistema("leer la revisión del aparato", e))? as u8;
        Ok((ids as u16, (ids >> 16) as u16, rev))
    }

    /// Vuelve a encenderlo tras una suspensión.
    pub fn despertar(&mut self) -> Result<(), Fallo> {
        Capacidades::de(&self.aparato).despertar().con("poner el chip en D0 al reanudar")?;
        self.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("habilitar el bus maestro", e))
    }

    /// Antes de soltar la memoria de DMA: sin acceso al bus.
    pub fn callar(&self) {
        let _ = self.aparato.bus_maestro(false);
    }

    /// `true` si la primera palabra de configuración ya no es la del aparato.
    pub fn comprobar_presencia(&mut self) -> bool {
        if !self.perdido && !matches!(self.aparato.config_leer(0, 4), Ok(v) if v as u32 != u32::MAX) {
            self.perdido = true;
        }
        !self.perdido
    }

    fn lugar(&mut self, registro: u32) -> Option<usize> {
        if self.perdido {
            return None;
        }
        let o = (self.traducir)(&self.regs, registro);
        match o {
            Some(o) if o % 4 == 0 && o.saturating_add(4) <= self.regs.largo() => Some(o),
            _ => {
                self.mala.get_or_insert(registro);
                None
            }
        }
    }
}

impl Bus for Pcie {
    fn leer(&mut self, registro: u32) -> u32 {
        match self.lugar(registro) {
            Some(o) => self.regs.leer32(o),
            None => u32::MAX,
        }
    }

    fn escribir(&mut self, registro: u32, valor: u32) {
        if let Some(o) = self.lugar(registro) {
            self.regs.escribir32(o, valor);
        }
    }

    fn ausente(&self) -> bool {
        self.perdido
    }

    fn fallo(&self) -> Option<String> {
        self.mala.map(|r| alloc::format!("(la dirección {:#010x} no tiene ventana en el BAR)", r))
    }
}
