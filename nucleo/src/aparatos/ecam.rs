//! Acceso al espacio de configuración PCI Express por ECAM (tabla MCFG).
//!
//! Cada región de la MCFG cubre un segmento y un rango de buses. La dirección
//! de un registro es `base + (bus << 20) + (dispositivo << 15) + (función << 12)
//! + registro`, con el número de bus **absoluto**: la base de la MCFG es la del
//! bus 0 del segmento aunque el rango empiece en otro bus (E-003).
//!
//! No se mapean los 256 MiB de un segmento: cada bus se mapea (1 MiB, sin
//! caché) la primera vez que la enumeración lo visita, y queda mapeado para
//! siempre. Después de la enumeración el conjunto de buses mapeados no cambia,
//! así que leer y escribir no toma candados: cada acceso es una sola
//! instrucción del ancho pedido sobre memoria sin caché, y se puede hacer
//! desde una interrupción.
//!
//! Un bus sin mapear, un segmento sin región o un registro fuera de los 4096
//! bytes de la función se leen como todo unos (lo mismo que una función que no
//! existe) y no se escriben.

use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU64, Ordering};

use comun::llamadas::{Cache, Error};

use super::pci::Direccion;
use crate::memoria::DirFisica;
use crate::memoria::zona_nucleo;
use crate::sinc::{Candado, Una};

/// Bytes de configuración de un bus (32 dispositivos × 8 funciones × 4 KiB).
const BYTES_POR_BUS: u64 = 1 << 20;
/// Bytes de configuración de una función.
pub const BYTES_POR_FUNCION: u16 = 4096;

/// Una región de la MCFG con sus buses mapeados.
struct Region {
    segmento: u16,
    bus_inicio: u8,
    bus_fin: u8,
    /// Dirección física de la configuración del bus 0 del segmento.
    base: u64,
    /// Dirección virtual de cada bus mapeado (0 = sin mapear).
    buses: [AtomicU64; 256],
}

static REGIONES: Una<Vec<Region>> = Una::new();
/// Serializa los mapeos nuevos (solo durante la enumeración).
static MAPEANDO: Candado<()> = Candado::new(());

/// Lee las regiones de la MCFG. Devuelve cuántas sirven. Una entrada con base
/// 0, con el rango de buses al revés o cuya región no cabe en las direcciones
/// físicas se avisa y se omite.
pub fn iniciar() -> usize {
    let mut regiones = Vec::new();
    for r in crate::acpi::otras::regiones_ecam() {
        let fin_fisico = (u64::from(r.bus_fin) + 1)
            .checked_mul(BYTES_POR_BUS)
            .and_then(|bytes| r.base.checked_add(bytes));
        if r.base == 0 || r.bus_inicio > r.bus_fin || fin_fisico.is_none_or(|f| !DirFisica(f - 1).es_valida()) {
            crate::aviso!(
                "pci: región ECAM inválida en la MCFG (base {:#x}, segmento {}, buses {:#04x}..={:#04x}); se omite",
                r.base,
                r.segmento,
                r.bus_inicio,
                r.bus_fin
            );
            continue;
        }
        if regiones.iter().any(|o: &Region| o.segmento == r.segmento && o.bus_inicio <= r.bus_fin && r.bus_inicio <= o.bus_fin) {
            crate::aviso!(
                "pci: la región ECAM del segmento {} (buses {:#04x}..={:#04x}) se superpone con otra; se omite",
                r.segmento,
                r.bus_inicio,
                r.bus_fin
            );
            continue;
        }
        if regiones.try_reserve(1).is_err() {
            crate::error!("pci: sin memoria para las regiones ECAM");
            break;
        }
        regiones.push(Region {
            segmento: r.segmento,
            bus_inicio: r.bus_inicio,
            bus_fin: r.bus_fin,
            base: r.base,
            buses: [const { AtomicU64::new(0) }; 256],
        });
    }
    let cantidad = regiones.len();
    if REGIONES.iniciar(regiones).is_err() {
        crate::aviso!("pci: las regiones ECAM ya estaban iniciadas");
    }
    cantidad
}

/// Regiones utilizables: `(segmento, bus_inicio, bus_fin)`.
pub fn regiones() -> impl Iterator<Item = (u16, u8, u8)> {
    let regiones: &'static [Region] = match REGIONES.intentar_obtener() {
        Some(v) => v,
        None => &[],
    };
    regiones
        .iter()
        .map(|r| (r.segmento, r.bus_inicio, r.bus_fin))
}

fn region(segmento: u16, bus: u8) -> Option<&'static Region> {
    REGIONES
        .intentar_obtener()?
        .iter()
        .find(|r| r.segmento == segmento && r.bus_inicio <= bus && bus <= r.bus_fin)
}

/// Mapea la configuración del bus `bus` del segmento `segmento` si todavía no
/// lo está. `NoEncontrado` si ninguna región de la MCFG lo cubre.
pub fn mapear_bus(segmento: u16, bus: u8) -> Result<(), Error> {
    let r = region(segmento, bus).ok_or(Error::NoEncontrado)?;
    let ranura = &r.buses[usize::from(bus)];
    if ranura.load(Ordering::Acquire) != 0 {
        return Ok(());
    }
    let _mapeando = MAPEANDO.lock();
    if ranura.load(Ordering::Acquire) != 0 {
        return Ok(());
    }
    // E-003: el bus es absoluto; la base es la del bus 0 del segmento.
    let fisica = r.base + u64::from(bus) * BYTES_POR_BUS;
    let virtual_ = zona_nucleo::mapear_mmio(DirFisica(fisica), BYTES_POR_BUS, Cache::SinCache)?;
    ranura.store(virtual_.0, Ordering::Release);
    Ok(())
}

/// Dirección virtual del registro, si el bus está mapeado y el acceso de
/// `ancho` bytes cabe alineado en la función.
fn puntero(d: Direccion, registro: u16, ancho: u16) -> Option<u64> {
    if d.dispositivo >= 32 || d.funcion >= 8 {
        return None;
    }
    if registro % ancho != 0 || u32::from(registro) + u32::from(ancho) > u32::from(BYTES_POR_FUNCION) {
        return None;
    }
    let base = region(d.segmento, d.bus)?.buses[usize::from(d.bus)].load(Ordering::Acquire);
    if base == 0 {
        return None;
    }
    Some(base + (u64::from(d.dispositivo) << 15) + (u64::from(d.funcion) << 12) + u64::from(registro))
}

pub fn leer8(d: Direccion, registro: u16) -> u8 {
    match puntero(d, registro, 1) {
        // SEGURIDAD: dirección dentro del MiB del bus, mapeado sin caché para
        // siempre por `mapear_bus`; un byte siempre está alineado.
        Some(p) => unsafe { read_volatile(p as *const u8) },
        None => u8::MAX,
    }
}

pub fn leer16(d: Direccion, registro: u16) -> u16 {
    match puntero(d, registro, 2) {
        // SEGURIDAD: como en `leer8`; `puntero` comprobó la alineación a 2.
        Some(p) => unsafe { read_volatile(p as *const u16) },
        None => u16::MAX,
    }
}

pub fn leer32(d: Direccion, registro: u16) -> u32 {
    match puntero(d, registro, 4) {
        // SEGURIDAD: como en `leer8`; `puntero` comprobó la alineación a 4.
        Some(p) => unsafe { read_volatile(p as *const u32) },
        None => u32::MAX,
    }
}

pub fn escribir8(d: Direccion, registro: u16, valor: u8) {
    if let Some(p) = puntero(d, registro, 1) {
        // SEGURIDAD: como en `leer8`.
        unsafe { write_volatile(p as *mut u8, valor) };
    }
}

pub fn escribir16(d: Direccion, registro: u16, valor: u16) {
    if let Some(p) = puntero(d, registro, 2) {
        // SEGURIDAD: como en `leer16`.
        unsafe { write_volatile(p as *mut u16, valor) };
    }
}

pub fn escribir32(d: Direccion, registro: u16, valor: u32) {
    if let Some(p) = puntero(d, registro, 4) {
        // SEGURIDAD: como en `leer32`.
        unsafe { write_volatile(p as *mut u32, valor) };
    }
}

/// Lee `ancho` bytes (1, 2 o 4) y los devuelve en los bits bajos.
pub fn leer(d: Direccion, registro: u16, ancho: u8) -> u32 {
    match ancho {
        1 => u32::from(leer8(d, registro)),
        2 => u32::from(leer16(d, registro)),
        _ => leer32(d, registro),
    }
}

/// Escribe los `ancho` bytes bajos de `valor` (1, 2 o 4).
pub fn escribir(d: Direccion, registro: u16, ancho: u8, valor: u32) {
    match ancho {
        1 => escribir8(d, registro, valor as u8),
        2 => escribir16(d, registro, valor as u16),
        _ => escribir32(d, registro, valor),
    }
}
