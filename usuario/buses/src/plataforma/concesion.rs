//! La memoria que se le concede a quien maneja un aparato del ACPI cuyos
//! registros no están en su `_CRS` sino en una tabla. Hoy, el TPM: la ventana
//! fija de la interfaz TIS/CRB (TCG PTP) y, si la tabla `TPM2` dice que habla
//! por CRB, su área de control y los búferes que esta nombra. Nada más.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::acpi::PuertosEs;
use controlador::buses::concesion::Concesion;
use controlador::pci::Registros;
use controlador::{Causa, Con, Fallo};
use nv::{Memoria, Recurso};

const PAGINA: u64 = 4096;
/// Las cinco localidades del TPM, de 4 KiB cada una.
const VENTANA_TPM: (u64, u64) = (0xfed4_0000, 0x5000);
/// Métodos de arranque de `TPM2` que usan el área de control CRB.
const CON_CRB: [u32; 3] = [2, 7, 8];
/// El área de control: la cabecera de 0x40 bytes va antes.
const CABECERA_CRB: u64 = 0x40;
const CONTROL_CRB: u64 = 0x30;
/// Un búfer de órdenes o de respuestas como mucho.
const MAXIMO_BUFER: u64 = 64 * 1024;

pub struct DeAparato {
    memoria: Option<Recurso>,
    permitidos: Vec<(u64, u64)>,
}

/// Las páginas que cubren `base..base + largo`.
fn paginas(base: u64, largo: u64) -> Option<(u64, u64)> {
    let desde = base & !(PAGINA - 1);
    let hasta = base.checked_add(largo)?.checked_next_multiple_of(PAGINA)?;
    Some((desde, hasta - desde))
}

/// Lo que se concede según las tablas del aparato.
pub fn para(tablas: &[(String, Vec<u8>)], memoria: Option<Recurso>) -> DeAparato {
    let mut permitidos = Vec::new();
    permitidos.push(VENTANA_TPM);
    let tabla = tablas.iter().find(|(f, _)| f == "TPM2").map(|(_, t)| t.as_slice());
    // Tras el encabezado: plataforma (2), reservado (2), área de control (8),
    // método de arranque (4).
    let campo = |t: &[u8], en: usize, n: usize| t.get(en..en + n).map(|b| b.iter().rev().fold(0u64, |a, &x| (a << 8) | u64::from(x)));
    let control = tabla.and_then(|t| Some((campo(t, 40, 8)?, campo(t, 48, 4)? as u32)));
    if let Some((control, metodo)) = control
        && control >= CABECERA_CRB
        && CON_CRB.contains(&metodo)
        && let Some(area) = paginas(control - CABECERA_CRB, CABECERA_CRB + CONTROL_CRB)
    {
        permitidos.push(area);
        if let Some(m) = &memoria {
            permitidos.extend(buferes(m, area, control));
        }
    }
    DeAparato { memoria, permitidos }
}

/// Los búferes que declara el área de control.
fn buferes(recurso: &Recurso, area: (u64, u64), control: u64) -> Vec<(u64, u64)> {
    let leidos = (|| -> Option<[(u64, u64); 2]> {
        let memoria = Memoria::fisica(recurso, area.0, area.1).ok()?;
        let r = Registros::desde(memoria, (control - area.0) as usize, CONTROL_CRB as usize).ok()?;
        let junto = |bajo: u32, alto: u32| u64::from(bajo) | (u64::from(alto) << 32);
        // Tamaño y dirección de órdenes, y tamaño y dirección de respuestas.
        let ordenes = (junto(r.leer32(0x1c), r.leer32(0x20)), u64::from(r.leer32(0x18)));
        let respuestas = (junto(r.leer32(0x28), r.leer32(0x2c)), u64::from(r.leer32(0x24)));
        Some([ordenes, respuestas])
    })();
    leidos
        .into_iter()
        .flatten()
        .filter(|(base, largo)| *base != 0 && *base != u64::MAX && *largo != 0 && *largo <= MAXIMO_BUFER)
        .filter_map(|(base, largo)| paginas(base, largo))
        .collect()
}

impl Concesion for DeAparato {
    fn puertos(&self, base: u16, cantidad: u16) -> Result<Box<dyn PuertosEs>, Fallo> {
        Err(Fallo::nuevo(Causa::Rechazado, format!("{} puertos desde {:#x}: a este aparato no se le conceden puertos", cantidad, base)))
    }

    fn memoria(&self, base: u64, largo: u64) -> Result<Memoria, Fallo> {
        let dentro = base % PAGINA == 0
            && largo % PAGINA == 0
            && largo != 0
            && self.permitidos.iter().any(|(b, l)| base >= *b && base.checked_add(largo).is_some_and(|f| f <= b.saturating_add(*l)));
        if !dentro {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("{:#x} bytes de memoria desde {:#x}: no son de este aparato", largo, base)));
        }
        let recurso = self.memoria.as_ref().ok_or_else(|| Fallo::no_soportado("conceder memoria sin su recurso"))?;
        Memoria::fisica(recurso, base, largo).con("MemoriaFisica")
    }
}
