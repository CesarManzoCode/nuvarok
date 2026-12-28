//! Los registros por PCIe: un BAR de memoria, con cada acceso comprobado (un
//! desplazamiento fuera del BAR o desalineado es un fallo y no un pánico).

use controlador::fallo::{Causa, Fallo};
use controlador::pci::Registros;

pub struct Mmio(pub Registros);

impl Mmio {
    fn comprobar(&self, dir: u32, ancho: usize) -> Result<usize, Fallo> {
        let d = dir as usize;
        if !matches!(ancho, 1 | 2 | 4) || d % ancho != 0 || d.checked_add(ancho).is_none_or(|fin| fin > self.0.largo()) {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                alloc::format!("registro {:#x} de {} bytes fuera del BAR de {:#x}", dir, ancho, self.0.largo()),
            ));
        }
        Ok(d)
    }

    pub fn leer(&self, dir: u32, ancho: usize) -> Result<u32, Fallo> {
        let d = self.comprobar(dir, ancho)?;
        Ok(match ancho {
            1 => u32::from(self.0.leer8(d)),
            2 => u32::from(self.0.leer16(d)),
            _ => self.0.leer32(d),
        })
    }

    pub fn escribir(&self, dir: u32, ancho: usize, valor: u32) -> Result<(), Fallo> {
        let d = self.comprobar(dir, ancho)?;
        match ancho {
            1 => self.0.escribir8(d, valor as u8),
            2 => self.0.escribir16(d, valor as u16),
            _ => self.0.escribir32(d, valor),
        }
        Ok(())
    }
}
