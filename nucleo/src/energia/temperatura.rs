//! Temperatura del procesador (Tctl) por la red de administración del
//! sistema (SMN) de AMD, familias 17h y 19h.
//!
//! [I-013](../../../docs/investigacion/externa/I-013.md), sección 7: el
//! registro de temperatura está en la dirección SMN 0x59800 y se lee con el
//! par índice/dato de la configuración PCI de la raíz (00:00.0, registros
//! 0x60 y 0x64). Tctl son los bits 31:21 en octavos de grado; si el bit 19
//! está puesto o los bits 17:16 valen 11, la escala tiene un desplazamiento
//! de −49 °C.
//!
//! El par índice/dato es un recurso compartido de la raíz: este módulo es el
//! único que lo usa en el núcleo y lo ofrece a las demás piezas con
//! `leer_smn`. La configuración de 00:00.0 se mapea una vez (4 KiB, sin
//! caché) desde la MCFG; sin MCFG se usan los puertos 0xCF8/0xCFC.

use core::sync::atomic::{AtomicI64, AtomicI32, Ordering};

use comun::llamadas::{Cache, Error};

use crate::cpu::caracteristicas;
use crate::cpu::registros;
use crate::sinc::{Candado, Una};

const REGISTRO_INDICE_SMN: u16 = 0x60;
const REGISTRO_DATO_SMN: u16 = 0x64;
const SMN_TEMPERATURA: u32 = 0x0005_9800;
const DESPLAZAMIENTO_RANGO_CERO_MC: i32 = -49_000;
/// Una lectura vale por 100 ms.
const VIGENCIA_NS: i64 = 100_000_000;
const PUERTO_DIRECCION_PCI: u16 = 0xCF8;
const PUERTO_DATO_PCI: u16 = 0xCFC;
const SIN_LECTURA: i32 = i32::MIN;

/// Cómo se llega a la configuración de 00:00.0.
enum Acceso {
    /// Dirección virtual de los 4 KiB de configuración de 00:00.0.
    Ecam(usize),
    Puertos,
}

static ACCESO: Una<Acceso> = Una::new();
/// Serializa el par índice/dato.
static SMN: Candado<()> = Candado::new(());
static ULTIMA_MC: AtomicI32 = AtomicI32::new(SIN_LECTURA);
static ULTIMO_INSTANTE: AtomicI64 = AtomicI64::new(0);

/// `true` si este procesador tiene Tctl en SMN.
fn soportado() -> bool {
    let c = caracteristicas::caracteristicas();
    c.es_amd() && (c.familia == 0x17 || c.familia == 0x19)
}

/// Prepara el acceso (lo llama `energia::iniciar`). Sin soporte no hace nada.
pub fn iniciar() {
    if !soportado() || ACCESO.esta_iniciada() {
        return;
    }
    let ecam = crate::acpi::otras::regiones_ecam().find(|r| r.segmento == 0 && r.bus_inicio == 0);
    let acceso = match ecam {
        Some(region) => match crate::acpi::tablas::mapear(region.base, 4096, Cache::SinCache) {
            Ok(virtual_) => Acceso::Ecam(virtual_),
            Err(e) => {
                crate::aviso!("energía: no se pudo mapear la configuración de 00:00.0 ({:?}); se usan los puertos PCI", e);
                Acceso::Puertos
            }
        },
        None => Acceso::Puertos,
    };
    let _ = ACCESO.iniciar(acceso);
    match temperatura_mc() {
        Ok(mc) => crate::info!("energía: temperatura del procesador {}.{:03} °C", mc / 1000, (mc % 1000).abs()),
        Err(e) => crate::aviso!("energía: no se pudo leer la temperatura ({:?})", e),
    }
}

fn escribir_config(acceso: &Acceso, registro: u16, valor: u32) {
    match acceso {
        Acceso::Ecam(base) => {
            // SEGURIDAD: `base` es la configuración de 00:00.0 mapeada sin
            // caché (4 KiB); el registro es 0x60 o 0x64, alineado y dentro.
            unsafe { core::ptr::write_volatile((base + usize::from(registro)) as *mut u32, valor) }
        }
        Acceso::Puertos => {
            // SEGURIDAD: 0xCF8/0xCFC es el mecanismo 1 de configuración PCI;
            // la dirección es la de 00:00.0 con el registro alineado. El
            // candado `SMN` serializa el par dirección/dato de este módulo.
            unsafe {
                registros::salida_puerto_32(PUERTO_DIRECCION_PCI, 0x8000_0000 | u32::from(registro & 0xFC));
                registros::salida_puerto_32(PUERTO_DATO_PCI, valor);
            }
        }
    }
}

fn leer_config(acceso: &Acceso, registro: u16) -> u32 {
    match acceso {
        Acceso::Ecam(base) => {
            // SEGURIDAD: igual que en `escribir_config`.
            unsafe { core::ptr::read_volatile((base + usize::from(registro)) as *const u32) }
        }
        Acceso::Puertos => {
            // SEGURIDAD: igual que en `escribir_config`.
            unsafe {
                registros::salida_puerto_32(PUERTO_DIRECCION_PCI, 0x8000_0000 | u32::from(registro & 0xFC));
                registros::entrada_puerto_32(PUERTO_DATO_PCI)
            }
        }
    }
}

/// Lee la dirección `direccion` de la SMN. Es el único acceso del núcleo al
/// par índice/dato de la raíz; se puede llamar desde cualquier contexto.
pub fn leer_smn(direccion: u32) -> Result<u32, Error> {
    if !soportado() {
        return Err(Error::NoSoportado);
    }
    let acceso = ACCESO.intentar_obtener().ok_or(Error::EstadoIncorrecto)?;
    let _guarda = SMN.lock();
    escribir_config(acceso, REGISTRO_INDICE_SMN, direccion);
    Ok(leer_config(acceso, REGISTRO_DATO_SMN))
}

/// Convierte el registro de temperatura en milésimas de grado.
fn convertir(registro: u32) -> i32 {
    let octavos = (registro >> 21) as i32;
    let mut mc = octavos * 125;
    if registro & (1 << 19) != 0 || (registro >> 16) & 0b11 == 0b11 {
        mc += DESPLAZAMIENTO_RANGO_CERO_MC;
    }
    mc
}

/// La última temperatura que se leyó del hardware, en milésimas de grado
/// Celsius, y el instante de esa lectura (reloj monotónico, ns). No toca el
/// hardware ni toma candados: `None` si nadie la ha leído todavía.
pub fn ultima_lectura_mc() -> Option<(i32, i64)> {
    let mc = ULTIMA_MC.load(Ordering::Relaxed);
    (mc != SIN_LECTURA).then(|| (mc, ULTIMO_INSTANTE.load(Ordering::Relaxed)))
}

/// Tctl en milésimas de grado Celsius. Lee el hardware como mucho cada 100 ms.
pub fn temperatura_mc() -> Result<i32, Error> {
    let ahora = crate::reloj::monotonico();
    let ultima = ULTIMA_MC.load(Ordering::Relaxed);
    if ultima != SIN_LECTURA && ahora.saturating_sub(ULTIMO_INSTANTE.load(Ordering::Relaxed)) < VIGENCIA_NS {
        return Ok(ultima);
    }
    let registro = leer_smn(SMN_TEMPERATURA)?;
    if registro == u32::MAX {
        return Err(Error::Hardware);
    }
    let mc = convertir(registro);
    ULTIMA_MC.store(mc, Ordering::Relaxed);
    ULTIMO_INSTANTE.store(ahora, Ordering::Relaxed);
    Ok(mc)
}
