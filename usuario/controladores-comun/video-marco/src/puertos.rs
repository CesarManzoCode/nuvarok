//! Puertos de E/S que no salen de un BAR: los fijos de una tarjeta VGA. El
//! núcleo solo los da a quien tenga el recurso de puertos.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use core::arch::asm;

use biblioteca::Recurso;
use controlador::buses::acpi::PuertosEs;
use controlador::{Causa, Con, Fallo};

/// Con qué nombre llega en `Contexto::recursos`.
pub const RECURSO_PUERTOS: &str = "puertos";

struct Fijos {
    base: u16,
    largo: u16,
}

impl Fijos {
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

impl PuertosEs for Fijos {
    fn largo(&self) -> u16 {
        self.largo
    }

    acceso!(leer8, escribir8, u8, "al", 1);
    acceso!(leer16, escribir16, u16, "ax", 2);
    acceso!(leer32, escribir32, u32, "eax", 4);
}

/// Habilita `largo` puertos desde `base` con el recurso que entregó el servicio.
pub fn fijos(recursos: &[(String, Recurso)], base: u16, largo: u16) -> Result<Box<dyn PuertosEs>, Fallo> {
    let Some((_, recurso)) = recursos.iter().find(|(n, _)| n == RECURSO_PUERTOS) else {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            format!(
                "hacen falta los puertos de E/S {:#x}..{:#x} y el servicio no entregó el recurso «{}»",
                base,
                base.saturating_add(largo),
                RECURSO_PUERTOS
            ),
        ));
    };
    recurso.puertos_es(base, u32::from(largo), true).con(&format!("PuertosEs({:#x}, {})", base, largo))?;
    Ok(Box::new(Fijos { base, largo }))
}
