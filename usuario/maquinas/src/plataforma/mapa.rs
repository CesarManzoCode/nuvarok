//! Disposición física de la PC virtual. Lo que comparten la plataforma, las
//! tablas ACPI, el mapa e820 y el puente PCI.

/// Fin de la memoria convencional (debajo de la EBDA).
pub const FIN_BAJA: u64 = 0x9_FC00;
/// Ventana de vídeo heredada, sin memoria: `[0xA0000, 0xC0000)`.
pub const INICIO_VIDEO: u64 = 0xA_0000;
pub const INICIO_ROM: u64 = 0xC_0000;
/// Donde va el RSDP y las tablas ACPI (zona de ROM que el sistema registra).
pub const TABLAS_ACPI: u64 = 0xE_0000;
pub const UN_MIB: u64 = 0x10_0000;
/// Mayor fin de la memoria por debajo de 4 GiB; el resto va a partir de 4 GiB.
pub const FIN_MEMORIA_BAJA_MAXIMO: u64 = 0xC000_0000;
pub const CUATRO_GIB: u64 = 1 << 32;

/// Ventana de MMIO para los BAR de PCI: `[base, base + largo)`.
pub const PCI_MMIO_BASE: u64 = 0xC000_0000;
pub const PCI_MMIO_LARGO: u64 = 0x2000_0000;
/// Ventana de puertos para los BAR de PCI.
pub const PCI_PUERTOS_BASE: u64 = 0x1000;
pub const PCI_PUERTOS_LARGO: u64 = 0xF000;
/// Espacio de configuración mapeado en memoria (ECAM) del bus 0: 1 MiB. La
/// MCFG se anuncia si el puente PCI registra un aparato aquí.
pub const ECAM_BASE: u64 = 0xE000_0000;
pub const ECAM_LARGO: u64 = 0x10_0000;
/// Puertos del mecanismo de configuración 1 (`0xCF8`/`0xCFC`). La DSDT
/// describe el puente si hay algo registrado en ellos o en el ECAM.
pub const PCI_CONFIGURACION: u64 = 0xCF8;
/// GSI de las cuatro líneas INTx: la patilla `p` (0 = INTA) de la ranura `r`
/// va a `GSI_PCI + (r + p) % 4`.
pub const GSI_PCI: u32 = 16;
pub const LINEAS_PCI: u32 = 4;

pub const IOAPIC: u64 = 0xFEC0_0000;
pub const HPET: u64 = 0xFED0_0000;
pub const APIC_LOCAL: u64 = 0xFEE0_0000;

/// Puertos de ACPI (bloques PM1 y temporizador).
pub const PM1_EVENTOS: u16 = 0x600;
pub const PM1_CONTROL: u16 = 0x604;
pub const PM_TEMPORIZADOR: u16 = 0x608;
/// Puerto de control de reinicio.
pub const CONTROL_REINICIO: u16 = 0xCF9;
/// Valor de SLP_TYP que apaga (el que publica `\_S5` en la DSDT).
pub const SLP_TIPO_APAGAR: u16 = 5;

/// Patilla del IOAPIC donde llega la IRQ heredada `irq` (la 0 va al GSI 2).
pub const fn gsi_de_irq(irq: u8) -> u8 {
    if irq == 0 { 2 } else { irq }
}
/// IRQ heredada de la interrupción de control de ACPI (SCI).
pub const IRQ_SCI: u8 = 9;
