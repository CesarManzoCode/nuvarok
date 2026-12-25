//! Otras tablas ACPI: HPET, MCFG, IVRS, DMAR, FACS, SRAT y SLIT.
//!
//! Aquí solo se localizan e interpretan los campos estáticos. La IOMMU
//! interpreta la IVRS o la DMAR, el reparto de memoria por nodos usará SRAT y SLIT, y
//! energía usa el FACS.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU32, Ordering};

use comun::llamadas::Error;

use super::tablas::{self, LARGO_CABECERA, firma_texto, leer_u8, leer_u16, leer_u32, leer_u64, tabla};

// --- HPET -------------------------------------------------------------------------

/// Datos de la tabla HPET.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HpetAcpi {
    /// Dirección física de los registros.
    pub direccion: u64,
    /// Espacio de la dirección (0 = memoria; es el único que sirve).
    pub espacio: u8,
    /// Identificador del bloque tal como lo da la tabla.
    pub id_bloque: u32,
    /// Cantidad de comparadores del bloque.
    pub comparadores: u8,
    /// El contador principal es de 64 bits.
    pub contador_64: bool,
    /// El bloque puede reemplazar los temporizadores heredados (IRQ 0 y 8).
    pub reemplazo_heredado: bool,
    /// Identificador de fabricante PCI.
    pub id_fabricante: u16,
    /// Número del HPET dentro del sistema.
    pub numero: u8,
    /// Menor cantidad de tics que se puede programar en modo periódico sin perder interrupciones.
    pub minimo_tic: u16,
    pub proteccion_pagina: u8,
}

/// La tabla HPET, si existe y tiene el largo mínimo (56 bytes).
pub fn hpet() -> Option<HpetAcpi> {
    let t = tabla(*b"HPET", 0)?;
    if t.len() < 56 {
        return None;
    }
    let id = leer_u32(t, 36);
    Some(HpetAcpi {
        espacio: leer_u8(t, 40),
        direccion: leer_u64(t, 44),
        id_bloque: id,
        comparadores: (((id >> 8) & 0x1F) + 1) as u8,
        contador_64: id & (1 << 13) != 0,
        reemplazo_heredado: id & (1 << 15) != 0,
        id_fabricante: (id >> 16) as u16,
        numero: leer_u8(t, 52),
        minimo_tic: leer_u16(t, 53),
        proteccion_pagina: leer_u8(t, 55),
    })
}

// --- MCFG -------------------------------------------------------------------------

/// Una región de configuración PCI mapeada en memoria (ECAM).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionEcam {
    pub base: u64,
    pub segmento: u16,
    pub bus_inicio: u8,
    pub bus_fin: u8,
}

/// Las regiones ECAM de la tabla MCFG.
pub fn regiones_ecam() -> impl Iterator<Item = RegionEcam> {
    let cuerpo: &'static [u8] = match tabla(*b"MCFG", 0) {
        Some(t) if t.len() > 44 => &t[44..],
        _ => &[],
    };
    cuerpo.chunks_exact(16).map(|c| RegionEcam {
        base: leer_u64(c, 0),
        segmento: leer_u16(c, 8),
        bus_inicio: c[10],
        bus_fin: c[11],
    })
}

// --- IVRS, DMAR, SRAT, SLIT ----------------------------------------------------------------

/// La tabla IVRS completa (cabecera de 36 bytes, `IVinfo` en el 36 y las
/// definiciones de hardware desde el 48). La interpreta la pieza de la IOMMU.
pub fn ivrs() -> Option<&'static [u8]> {
    tabla(*b"IVRS", 0)
}

/// La tabla DMAR completa (Intel VT-d). La interpreta la pieza de la IOMMU.
pub fn dmar() -> Option<&'static [u8]> {
    tabla(*b"DMAR", 0)
}

/// La tabla HEST (fuentes de errores de hardware): la lee `aparatos` para
/// saber qué errores de PCIe atiende primero el firmware.
pub fn hest() -> Option<&'static [u8]> {
    tabla(*b"HEST", 0)
}

/// La tabla SRAT (afinidad de recursos), solo registrada.
pub fn srat() -> Option<&'static [u8]> {
    tabla(*b"SRAT", 0)
}

/// La tabla SLIT (distancias entre nodos), solo registrada.
pub fn slit() -> Option<&'static [u8]> {
    tabla(*b"SLIT", 0)
}

// --- FACS -------------------------------------------------------------------------

const FACS_FIRMA_HARDWARE: usize = 8;
const FACS_VECTOR_32: usize = 12;
const FACS_CANDADO_GLOBAL: usize = 16;
const FACS_BANDERAS: usize = 20;
const FACS_VECTOR_64: usize = 24;
const FACS_VERSION: usize = 32;
const FACS_LARGO_CON_VECTOR_64: usize = 32;

/// Banderas del FACS.
pub const FACS_S4BIOS: u32 = 1 << 0;
pub const FACS_ESPERA_64_BITS: u32 = 1 << 1;

const CANDADO_PENDIENTE: u32 = 1 << 0;
const CANDADO_POSEIDO: u32 = 1 << 1;

/// Acceso al FACS (Firmware ACPI Control Structure), la única tabla que el
/// sistema escribe: vector de reactivación del firmware y candado global.
#[derive(Clone, Copy, Debug)]
pub struct FacsRef {
    base: usize,
    largo: usize,
}

/// El FACS, si la FADT lo indicó y es válido.
pub fn facs() -> Option<FacsRef> {
    let region = tablas::region_facs()?;
    Some(FacsRef {
        base: region.direccion_virtual,
        largo: region.largo,
    })
}

impl FacsRef {
    fn leer32(&self, desplazamiento: usize) -> u32 {
        if desplazamiento + 4 > self.largo {
            return 0;
        }
        // SEGURIDAD: el FACS está mapeado de forma permanente con al menos
        // `largo` bytes, empieza alineado a 64 bytes y el desplazamiento es
        // múltiplo de 4 y cabe en el largo.
        unsafe { read_volatile((self.base + desplazamiento) as *const u32) }
    }

    fn escribir32(&self, desplazamiento: usize, valor: u32) {
        if desplazamiento + 4 > self.largo {
            return;
        }
        // SEGURIDAD: igual que en `leer32`; el FACS es memoria de firmware
        // que el sistema operativo debe escribir en estos campos.
        unsafe { write_volatile((self.base + desplazamiento) as *mut u32, valor) }
    }

    pub fn largo(&self) -> usize {
        self.largo
    }

    /// Versión de la estructura (0 si el FACS es de la revisión 0).
    pub fn version(&self) -> u8 {
        if self.largo <= FACS_VERSION {
            return 0;
        }
        // SEGURIDAD: el byte está dentro del largo mapeado.
        unsafe { read_volatile((self.base + FACS_VERSION) as *const u8) }
    }

    pub fn firma_hardware(&self) -> u32 {
        self.leer32(FACS_FIRMA_HARDWARE)
    }

    pub fn banderas(&self) -> u32 {
        self.leer32(FACS_BANDERAS)
    }

    /// Vector de reactivación de 32 bits (modo real, bajo 4 GiB).
    pub fn vector_reactivacion_32(&self) -> u32 {
        self.leer32(FACS_VECTOR_32)
    }

    pub fn fijar_vector_reactivacion_32(&self, direccion: u32) {
        self.escribir32(FACS_VECTOR_32, direccion);
    }

    /// `true` si el firmware acepta el vector de 64 bits.
    pub fn vector_64_soportado(&self) -> bool {
        self.largo >= FACS_LARGO_CON_VECTOR_64 && self.version() >= 1 && self.banderas() & FACS_ESPERA_64_BITS != 0
    }

    /// Vector de reactivación de 64 bits (0 si no está soportado).
    pub fn vector_reactivacion_64(&self) -> u64 {
        if !self.vector_64_soportado() {
            return 0;
        }
        u64::from(self.leer32(FACS_VECTOR_64)) | (u64::from(self.leer32(FACS_VECTOR_64 + 4)) << 32)
    }

    pub fn fijar_vector_reactivacion_64(&self, direccion: u64) -> Result<(), Error> {
        if !self.vector_64_soportado() {
            return Err(Error::NoSoportado);
        }
        self.escribir32(FACS_VECTOR_64, direccion as u32);
        self.escribir32(FACS_VECTOR_64 + 4, (direccion >> 32) as u32);
        Ok(())
    }

    fn candado_global(&self) -> Option<&AtomicU32> {
        if self.largo < FACS_CANDADO_GLOBAL + 4 {
            return None;
        }
        // SEGURIDAD: el campo está dentro de la región mapeada, alineado a 4
        // bytes, el mapeo dura mientras el sistema está encendido y el
        // protocolo del candado global exige accederlo con operaciones atómicas.
        Some(unsafe { &*((self.base + FACS_CANDADO_GLOBAL) as *const AtomicU32) })
    }

    /// Toma el candado global compartido con el firmware (ACPI 6.x, 5.2.10.1).
    /// Devuelve `true` si quedó tomado; `false` si lo tiene el firmware: queda
    /// marcado como pendiente y el firmware avisará con un evento de liberación
    /// (GBL_STS en PM1) cuando lo suelte.
    pub fn adquirir_candado_global(&self) -> bool {
        let Some(candado) = self.candado_global() else {
            return false;
        };
        loop {
            let viejo = candado.load(Ordering::Acquire);
            let mut nuevo = (viejo & !CANDADO_PENDIENTE) | CANDADO_POSEIDO;
            if viejo & CANDADO_POSEIDO != 0 {
                nuevo |= CANDADO_PENDIENTE;
            }
            if candado
                .compare_exchange(viejo, nuevo, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return nuevo & CANDADO_PENDIENTE == 0;
            }
        }
    }

    /// Suelta el candado global. Devuelve `true` si el firmware lo esperaba:
    /// en ese caso quien llama debe poner GBL_RLS en PM1 control.
    pub fn liberar_candado_global(&self) -> bool {
        let Some(candado) = self.candado_global() else {
            return false;
        };
        loop {
            let viejo = candado.load(Ordering::Acquire);
            let nuevo = viejo & !(CANDADO_PENDIENTE | CANDADO_POSEIDO);
            if candado
                .compare_exchange(viejo, nuevo, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return viejo & CANDADO_PENDIENTE != 0;
            }
        }
    }
}

// --- Resumen ------------------------------------------------------------------------

/// Registra con `info!` todas las tablas encontradas y lo más importante de cada una.
pub fn resumen() {
    let mut cantidad = 0usize;
    for (firma, fisica, largo) in tablas::tablas() {
        cantidad += 1;
        let datos = tabla(firma, 0);
        let (oem, revision) = match datos {
            Some(d) if d.len() >= LARGO_CABECERA => (core::str::from_utf8(&d[10..16]).unwrap_or("??????"), d[8]),
            _ => ("??????", 0),
        };
        crate::info!(
            "ACPI: {} en {:#x}, {} bytes, revisión {}, OEM \"{}\"",
            firma_texto(&firma),
            fisica,
            largo,
            revision,
            oem.trim_end()
        );
    }
    if cantidad == 0 {
        crate::aviso!("ACPI: no hay tablas registradas");
        return;
    }
    if let Some(f) = super::fadt::fadt() {
        crate::info!(
            "ACPI: FADT rev {}.{}: SCI GSI {}, SMI_CMD {:#x}, banderas {:#x}, arquitectura heredada {:#x}{}",
            f.revision,
            f.version_menor,
            f.sci_int,
            f.smi_cmd,
            f.banderas,
            f.iapc_boot_arch,
            if f.hw_reducido() { ", hardware reducido" } else { "" }
        );
    }
    let cpus = super::madt::cpus().count();
    let habilitadas = super::madt::cpus().filter(|c| c.habilitada).count();
    let ioapics = super::madt::ioapics().count();
    if cpus != 0 {
        crate::info!(
            "ACPI: MADT con {} CPU ({} habilitadas), {} IOAPIC, APIC local en {:#x}",
            cpus,
            habilitadas,
            ioapics,
            super::madt::direccion_apic_local()
        );
    }
    if let Some(h) = hpet() {
        crate::info!(
            "ACPI: HPET en {:#x}: {} comparadores, contador de {} bits, fabricante {:#x}, tic mínimo {}",
            h.direccion,
            h.comparadores,
            if h.contador_64 { 64 } else { 32 },
            h.id_fabricante,
            h.minimo_tic
        );
    }
    for r in regiones_ecam() {
        crate::info!(
            "ACPI: ECAM segmento {} buses {}..={} en {:#x}",
            r.segmento,
            r.bus_inicio,
            r.bus_fin,
            r.base
        );
    }
    if let Some(i) = ivrs() {
        crate::info!("ACPI: IVRS presente ({} bytes), la IOMMU la interpreta", i.len());
    }
    if let Some(d) = dmar() {
        crate::info!("ACPI: DMAR presente ({} bytes), la IOMMU la interpreta", d.len());
    }
    if let Some(s) = srat() {
        crate::info!("ACPI: SRAT presente ({} bytes)", s.len());
    }
    if let Some(s) = slit() {
        crate::info!("ACPI: SLIT presente ({} bytes)", s.len());
    }
    match facs() {
        Some(f) => crate::info!(
            "ACPI: FACS de {} bytes, versión {}, vector de 64 bits {}",
            f.largo(),
            f.version(),
            if f.vector_64_soportado() { "soportado" } else { "no soportado" }
        ),
        None => crate::aviso!("ACPI: no hay FACS utilizable"),
    }
}
