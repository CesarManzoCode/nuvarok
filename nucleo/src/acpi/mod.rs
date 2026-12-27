//! ACPI: tablas estáticas e intérprete AML.
//!
//! Esta pieza lee y valida las tablas que deja el firmware (RSDP, XSDT o RSDT,
//! FADT, MADT, HPET, MCFG, IVRS, DSDT, FACS…) y las expone como bytes o como
//! estructuras ya interpretadas. El código del firmware (DSDT, SSDT) lo
//! ejecuta el intérprete de `aml`.
//!
//! Orden de uso: `iniciar(rsdp)` una vez, en la CPU de arranque, después de
//! `memoria::iniciar`. Antes de eso, todas las consultas devuelven vacío.
//! `aml::iniciar()` va después, cuando ya andan el reloj y los hilos.

pub mod aml;
pub mod embebido;
pub mod espacios;
pub mod fadt;
pub mod madt;
pub mod otras;
pub mod smbios;
pub mod tablas;

pub use otras::resumen;
pub use tablas::{dsdt, iniciar, tabla, tablas};

/// Polaridad de una línea de interrupción.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Polaridad {
    /// La que corresponde al bus de la línea (ISA: alta; PCI: baja).
    Defecto,
    Alta,
    Baja,
}

/// Modo de disparo de una línea de interrupción.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disparo {
    /// El que corresponde al bus de la línea (ISA: flanco; PCI: nivel).
    Defecto,
    Flanco,
    Nivel,
}

impl Polaridad {
    /// Interpreta los bits 1:0 de las banderas de la MADT (MPS INTI flags).
    pub(crate) const fn desde_banderas(banderas: u16) -> Polaridad {
        match banderas & 0b11 {
            0b01 => Polaridad::Alta,
            0b11 => Polaridad::Baja,
            _ => Polaridad::Defecto,
        }
    }
}

impl Disparo {
    /// Interpreta los bits 3:2 de las banderas de la MADT (MPS INTI flags).
    pub(crate) const fn desde_banderas(banderas: u16) -> Disparo {
        match (banderas >> 2) & 0b11 {
            0b01 => Disparo::Flanco,
            0b11 => Disparo::Nivel,
            _ => Disparo::Defecto,
        }
    }
}
