//! MADT (tabla "APIC"): CPU, IOAPIC, sobrescrituras de interrupciones y NMI.
//!
//! Todas las consultas leen la tabla ya validada por `acpi::iniciar`; si no
//! hay MADT devuelven vacío (y `direccion_apic_local` el valor arquitectónico).

use super::tablas::{leer_u16, leer_u32, leer_u64, tabla};
use super::{Disparo, Polaridad};

/// Dirección arquitectónica del APIC local si la MADT no la dice.
const DIRECCION_APIC_LOCAL_POR_DEFECTO: u64 = 0xFEE0_0000;
/// Dónde empiezan las estructuras de interrupción dentro de la MADT.
const INICIO_ENTRADAS: usize = 44;
/// Bit 0 de las banderas de la MADT: hay PIC 8259 compatible.
const BANDERA_PCAT_COMPAT: u32 = 1;

const TIPO_APIC_LOCAL: u8 = 0;
const TIPO_IOAPIC: u8 = 1;
const TIPO_SOBRESCRITURA: u8 = 2;
const TIPO_NMI_LOCAL: u8 = 4;
const TIPO_DIRECCION_LOCAL: u8 = 5;
const TIPO_X2APIC_LOCAL: u8 = 9;
const TIPO_NMI_X2APIC: u8 = 0x0A;

/// Valor de `NmiLocal::uid_procesador` que significa "todos los procesadores".
pub const TODAS_LAS_CPU: u32 = 0xFFFF_FFFF;

/// Una CPU anunciada por el firmware (entrada tipo 0 o 9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuAcpi {
    pub apic_id: u32,
    pub uid: u32,
    /// Bit 0 de las banderas: la CPU está habilitada.
    pub habilitada: bool,
    /// Bit 1 de las banderas: si no está habilitada, se puede encender luego.
    pub en_linea_posible: bool,
}

/// Un IOAPIC (entrada tipo 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoApicAcpi {
    pub id: u8,
    pub direccion: u64,
    pub gsi_base: u32,
}

/// Sobrescritura de una IRQ de bus (entrada tipo 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sobrescritura {
    /// Bus de origen (0 = ISA).
    pub bus: u8,
    pub irq_origen: u8,
    pub gsi: u32,
    pub polaridad: Polaridad,
    pub disparo: Disparo,
}

/// Conexión de una NMI a una entrada LINT de un APIC local (tipos 4 y 0xA).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NmiLocal {
    /// UID del procesador, o `TODAS_LAS_CPU`.
    pub uid_procesador: u32,
    /// 0 = LINT0, 1 = LINT1.
    pub lint: u8,
    pub polaridad: Polaridad,
    pub disparo: Disparo,
}

/// Recorre las estructuras de interrupción de la MADT: (tipo, bytes completos).
struct Entradas {
    datos: &'static [u8],
    posicion: usize,
}

impl Iterator for Entradas {
    type Item = (u8, &'static [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let datos: &'static [u8] = self.datos;
        let resto = datos.get(self.posicion..)?;
        if resto.len() < 2 {
            return None;
        }
        let tipo = resto[0];
        let largo = usize::from(resto[1]);
        if largo < 2 || largo > resto.len() {
            // Estructura corrupta: se deja de leer.
            self.posicion = datos.len();
            return None;
        }
        self.posicion += largo;
        Some((tipo, &resto[..largo]))
    }
}

fn madt() -> Option<&'static [u8]> {
    tabla(*b"APIC", 0)
}

fn entradas() -> Entradas {
    Entradas {
        datos: madt().unwrap_or(&[]),
        posicion: INICIO_ENTRADAS,
    }
}

/// Las CPU de la MADT (entradas tipo 0 y 9), en el orden del firmware.
pub fn cpus() -> impl Iterator<Item = CpuAcpi> {
    entradas().filter_map(|(tipo, e)| match tipo {
        TIPO_APIC_LOCAL if e.len() >= 8 => {
            let banderas = leer_u32(e, 4);
            Some(CpuAcpi {
                apic_id: u32::from(e[3]),
                uid: u32::from(e[2]),
                habilitada: banderas & 1 != 0,
                en_linea_posible: banderas & 2 != 0,
            })
        }
        TIPO_X2APIC_LOCAL if e.len() >= 16 => {
            let banderas = leer_u32(e, 8);
            Some(CpuAcpi {
                apic_id: leer_u32(e, 4),
                uid: leer_u32(e, 12),
                habilitada: banderas & 1 != 0,
                en_linea_posible: banderas & 2 != 0,
            })
        }
        _ => None,
    })
}

/// Los IOAPIC de la MADT (entradas tipo 1).
pub fn ioapics() -> impl Iterator<Item = IoApicAcpi> {
    entradas().filter_map(|(tipo, e)| match tipo {
        TIPO_IOAPIC if e.len() >= 12 => Some(IoApicAcpi {
            id: e[2],
            direccion: u64::from(leer_u32(e, 4)),
            gsi_base: leer_u32(e, 8),
        }),
        _ => None,
    })
}

/// Las sobrescrituras de IRQ (entradas tipo 2).
pub fn sobrescrituras() -> impl Iterator<Item = Sobrescritura> {
    entradas().filter_map(|(tipo, e)| match tipo {
        TIPO_SOBRESCRITURA if e.len() >= 10 => {
            let banderas = leer_u16(e, 8);
            Some(Sobrescritura {
                bus: e[2],
                irq_origen: e[3],
                gsi: leer_u32(e, 4),
                polaridad: Polaridad::desde_banderas(banderas),
                disparo: Disparo::desde_banderas(banderas),
            })
        }
        _ => None,
    })
}

/// Las NMI de los APIC locales (entradas tipo 4 y 0xA).
pub fn nmis_locales() -> impl Iterator<Item = NmiLocal> {
    entradas().filter_map(|(tipo, e)| match tipo {
        TIPO_NMI_LOCAL if e.len() >= 6 => {
            let banderas = leer_u16(e, 3);
            // UID 0xFF significa "todos los procesadores".
            let uid = if e[2] == 0xFF { TODAS_LAS_CPU } else { u32::from(e[2]) };
            Some(NmiLocal {
                uid_procesador: uid,
                lint: e[5],
                polaridad: Polaridad::desde_banderas(banderas),
                disparo: Disparo::desde_banderas(banderas),
            })
        }
        TIPO_NMI_X2APIC if e.len() >= 12 => {
            let banderas = leer_u16(e, 2);
            Some(NmiLocal {
                uid_procesador: leer_u32(e, 4),
                lint: e[8],
                polaridad: Polaridad::desde_banderas(banderas),
                disparo: Disparo::desde_banderas(banderas),
            })
        }
        _ => None,
    })
}

/// Dirección física del APIC local: la de la cabecera, o la de la
/// sobrescritura de 64 bits (tipo 5) si existe.
pub fn direccion_apic_local() -> u64 {
    let Some(t) = madt() else {
        return DIRECCION_APIC_LOCAL_POR_DEFECTO;
    };
    let mut direccion = u64::from(leer_u32(t, 36));
    for (tipo, e) in entradas() {
        if tipo == TIPO_DIRECCION_LOCAL && e.len() >= 12 {
            let sobrescrita = leer_u64(e, 4);
            if sobrescrita != 0 {
                direccion = sobrescrita;
            }
        }
    }
    if direccion == 0 {
        DIRECCION_APIC_LOCAL_POR_DEFECTO
    } else {
        direccion
    }
}

/// `true` si la plataforma trae PIC 8259 compatible (bandera PCAT_COMPAT).
/// Sin MADT se supone que lo hay, para que se apague por si acaso.
pub fn tiene_pic_8259() -> bool {
    match madt() {
        Some(t) => leer_u32(t, 40) & BANDERA_PCAT_COMPAT != 0,
        None => true,
    }
}
