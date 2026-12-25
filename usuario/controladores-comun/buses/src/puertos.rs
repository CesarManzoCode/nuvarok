//! Los puertos de E/S de un BAR, que el núcleo habilita al pedirlo.

use alloc::boxed::Box;
use alloc::format;
use core::arch::asm;

use biblioteca::Aparato;
use controlador::buses::acpi::PuertosEs;
use controlador::{Con, Fallo};

/// Un rango de puertos ya habilitado a este proceso.
struct Puertos {
    base: u16,
    largo: u16,
}

impl Puertos {
    fn en(&self, d: u16, ancho: u16) -> Result<u16, Fallo> {
        match (d.checked_add(ancho), self.base.checked_add(d)) {
            (Some(fin), Some(puerto)) if fin <= self.largo => Ok(puerto),
            _ => Err(Fallo::protocolo(format!("el puerto {:#x}+{} se sale de {:#x} puertos", d, ancho, self.largo))),
        }
    }
}

macro_rules! acceso {
    ($leer:ident, $escribir:ident, $tipo:ty, $reg:tt, $ancho:literal) => {
        fn $leer(&self, d: u16) -> Result<$tipo, Fallo> {
            let puerto = self.en(d, $ancho)?;
            let valor: $tipo;
            // SEGURIDAD: el puerto es de un rango que el núcleo dio a este proceso.
            unsafe { asm!(concat!("in ", $reg, ", dx"), out($reg) valor, in("dx") puerto, options(nostack, preserves_flags)) };
            Ok(valor)
        }

        fn $escribir(&self, d: u16, valor: $tipo) -> Result<(), Fallo> {
            let puerto = self.en(d, $ancho)?;
            // SEGURIDAD: igual que al leer.
            unsafe { asm!(concat!("out dx, ", $reg), in("dx") puerto, in($reg) valor, options(nostack, preserves_flags)) };
            Ok(())
        }
    };
}

impl PuertosEs for Puertos {
    fn largo(&self) -> u16 {
        self.largo
    }

    acceso!(leer8, escribir8, u8, "al", 1);
    acceso!(leer16, escribir16, u16, "ax", 2);
    acceso!(leer32, escribir32, u32, "eax", 4);
}

/// Los puertos del BAR `numero`, que tiene que ser de E/S y de al menos
/// `minimo` puertos.
pub fn de_bar(aparato: &Aparato, numero: u32, minimo: u16) -> Result<Box<dyn PuertosEs>, Fallo> {
    let (memoria, tamano) = aparato.bar(numero).con(&format!("AparatoBar({})", numero))?;
    if memoria.is_some() {
        return Err(Fallo::protocolo(format!("el BAR {} es de memoria y no de puertos", numero)));
    }
    let registro = 0x10u32.saturating_add(numero.saturating_mul(4));
    let base = aparato.config_leer(registro, 4).con("AparatoConfigLeer del BAR")? as u32 & !3;
    let base = u16::try_from(base).map_err(|_| Fallo::protocolo(format!("el BAR {} apunta a {:#x}", numero, base)))?;
    let largo = u16::try_from(tamano).map_err(|_| Fallo::protocolo(format!("el BAR {} dice medir {:#x}", numero, tamano)))?;
    if base == 0 || largo < minimo {
        return Err(Fallo::protocolo(format!("el BAR {} no tiene puertos: base {:#x}, {} puertos", numero, base, largo)));
    }
    Ok(Box::new(Puertos { base, largo }))
}
