//! Temperatura del procesador: la red de administración del sistema (SMN) en
//! AMD desde la familia 17h, el puente norte en las familias 10h a 16h, y el
//! sensor digital de Intel.
//!
//! [I-013](../../../docs/investigacion/externa/I-013.md), sección 7: el
//! registro de temperatura está en la dirección SMN 0x59800 y se lee con el
//! par índice/dato de la configuración PCI de la raíz (00:00.0, registros
//! 0x60 y 0x64). Tctl son los bits 31:21 en octavos de grado; si el bit 19
//! está puesto o los bits 17:16 valen 11, la escala tiene un desplazamiento
//! de −49 °C.
//!
//! [I-062](../../../docs/investigacion/externa/I-062.md), sección 3: las
//! familias 10h a 16h dan el mismo campo en el registro 0xA4 de 00:18.3 (los
//! modelos 60h a 7Fh de la 15h, por el índice 0xB8/0xBC de 00:00.0), y los
//! Intel dicen cuánto falta para su máximo.
//!
//! El par índice/dato es un recurso compartido de la raíz: este módulo es el
//! único que lo usa en el núcleo y lo ofrece a las demás piezas con
//! `leer_smn`. La configuración de 00:00.0 se mapea una vez (4 KiB, sin
//! caché) desde la MCFG; sin MCFG se usan los puertos 0xCF8/0xCFC.

use core::sync::atomic::{AtomicI64, AtomicI32, Ordering};

use comun::llamadas::{Cache, Error};

use crate::cpu::caracteristicas::{self, Caracteristicas};
use crate::cpu::msr;
use crate::cpu::registros::{self, cpuid};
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

// Familias 10h a 16h de AMD: función y registros del puente norte.
const PUENTE_NORTE: u32 = 0x18;
const NB_TEMPERATURA: u8 = 0xA4;
const NB_DCT_CONFIGURACION: u8 = 0x94;
const DCT_DDR3: u32 = 1 << 8;
const REGISTRO_INDICE_NB: u16 = 0xB8;
const NB_F15_TEMPERATURA: u32 = 0xD820_0CA4;

// Intel.
const TERMICO_ESTADO: u32 = 0x19C;
const TERMICO_OBJETIVO: u32 = 0x1A2;
const TERMICO_ESTADO_PAQUETE: u32 = 0x1B1;
const LECTURA_VALIDA: u64 = 1 << 31;

/// De dónde sale la temperatura.
enum Fuente {
    Smn,
    PuenteNorte,
    /// Familia 15h, modelos 60h a 7Fh.
    IndiceNorte,
    /// Registro de Intel (del paquete o del núcleo) y su máximo en °C.
    Intel(u32, i32),
}

static FUENTE: Una<Fuente> = Una::new();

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
    c.es_amd() && matches!(c.familia, 0x17 | 0x19 | 0x1A)
}

/// Lee el registro `registro` de 00:18.`funcion`.
fn leer_puente_norte(funcion: u32, registro: u8) -> u32 {
    let _guarda = SMN.lock();
    // SEGURIDAD: es el mecanismo 1 de configuración PCI, solo lectura, con el
    // registro alineado y el par dirección/dato serializado por `SMN`.
    unsafe {
        registros::salida_puerto_32(
            PUERTO_DIRECCION_PCI,
            0x8000_0000 | PUENTE_NORTE << 11 | funcion << 8 | u32::from(registro & 0xFC),
        );
        registros::entrada_puerto_32(PUERTO_DATO_PCI)
    }
}

/// El sensor de los primeros de la familia 10h no es fiable (errata 319): los
/// de zócalo F, y los de AM2+ (se reconocen por usar DDR2).
fn sensor_fiable(c: &Caracteristicas) -> bool {
    const ZOCALO_F: u32 = 0;
    const ZOCALO_AM2_AM3: u32 = 1;
    if c.familia != 0x10 {
        return true;
    }
    match cpuid(0x8000_0001, 0).ebx >> 28 {
        ZOCALO_F => false,
        ZOCALO_AM2_AM3 => leer_puente_norte(2, NB_DCT_CONFIGURACION) & DCT_DDR3 != 0,
        _ => true,
    }
}

/// Máximo (°C) de los Atom que no lo dicen en su registro.
fn maximo_de_atom(c: &Caracteristicas) -> Option<i32> {
    Some(match (c.modelo, c.paso) {
        (0x1C, 10) => 100,
        (0x1C | 0x26 | 0x27 | 0x35, _) => 90,
        (0x36, _) => 100,
        (0x37, 9) => 110,
        (0x37 | 0x4A | 0x5A | 0x4C, _) => 90,
        (0x5C | 0x7A | 0x96 | 0x9C, _) => 105,
        _ => return None,
    })
}

fn elegir_fuente(c: &Caracteristicas) -> Option<Fuente> {
    if soportado() {
        return Some(Fuente::Smn);
    }
    if c.es_amd() && (0x10..=0x16).contains(&c.familia) {
        if !sensor_fiable(c) {
            crate::aviso!("energía: el sensor de temperatura de este procesador no es fiable (errata 319); no se usa");
            return None;
        }
        return Some(match (c.familia, c.modelo & 0xF0) {
            (0x15, 0x60 | 0x70) => Fuente::IndiceNorte,
            _ => Fuente::PuenteNorte,
        });
    }
    if &c.fabricante != b"GenuineIntel" || c.hoja_maxima < 6 {
        return None;
    }
    // Hoja 6 EAX: bit 0, sensor por núcleo; bit 6, del paquete.
    let sensores = cpuid(6, 0).eax;
    if sensores & 1 == 0 {
        return None;
    }
    let maximo = msr::leer_aqui(TERMICO_OBJETIVO)
        .map(|v| ((v >> 16) & 0xFF) as i32)
        .filter(|&grados| grados != 0)
        .or_else(|| maximo_de_atom(c));
    let Some(maximo) = maximo else {
        crate::aviso!("energía: este procesador no dice su temperatura máxima, así que la suya no se puede saber");
        return None;
    };
    Some(Fuente::Intel(if sensores & (1 << 6) != 0 { TERMICO_ESTADO_PAQUETE } else { TERMICO_ESTADO }, maximo))
}

/// Prepara el acceso (lo llama `energia::iniciar`). Sin soporte no hace nada.
pub fn iniciar() {
    if FUENTE.esta_iniciada() {
        return;
    }
    let Some(fuente) = elegir_fuente(caracteristicas::caracteristicas()) else { return };
    if matches!(fuente, Fuente::Smn | Fuente::IndiceNorte) {
        abrir_configuracion();
    }
    let _ = FUENTE.iniciar(fuente);
    match temperatura_mc() {
        Ok(mc) => crate::info!("energía: temperatura del procesador {}.{:03} °C", mc / 1000, (mc % 1000).abs()),
        Err(e) => crate::aviso!("energía: no se pudo leer la temperatura ({:?})", e),
    }
}

/// Deja listo el acceso a la configuración de 00:00.0.
fn abrir_configuracion() {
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
}

fn escribir_config(acceso: &Acceso, registro: u16, valor: u32) {
    match acceso {
        Acceso::Ecam(base) => {
            // SEGURIDAD: `base` es la configuración de 00:00.0 mapeada sin
            // caché (4 KiB); los registros que se usan están alineados y dentro.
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

/// Lee el sensor del procesador, en milésimas de grado.
fn leer_sensor() -> Result<i32, Error> {
    let crudo = match FUENTE.intentar_obtener().ok_or(Error::NoSoportado)? {
        Fuente::Smn => leer_smn(SMN_TEMPERATURA)?,
        // En estas familias el bit 19 no cambia la escala.
        Fuente::PuenteNorte => sin_bit_19(leer_puente_norte(3, NB_TEMPERATURA)),
        Fuente::IndiceNorte => {
            let acceso = ACCESO.intentar_obtener().ok_or(Error::EstadoIncorrecto)?;
            let _guarda = SMN.lock();
            escribir_config(acceso, REGISTRO_INDICE_NB, NB_F15_TEMPERATURA);
            sin_bit_19(leer_config(acceso, REGISTRO_INDICE_NB + 4))
        }
        Fuente::Intel(registro, maximo) => {
            let v = msr::leer_aqui(*registro).ok_or(Error::Hardware)?;
            // El del paquete no lleva bit de validez.
            if *registro == TERMICO_ESTADO && v & LECTURA_VALIDA == 0 {
                return Err(Error::DebeEsperar);
            }
            return Ok((maximo - ((v >> 16) & 0x7F) as i32) * 1000);
        }
    };
    if crudo == u32::MAX { Err(Error::Hardware) } else { Ok(convertir(crudo)) }
}

fn sin_bit_19(registro: u32) -> u32 {
    if registro == u32::MAX { registro } else { registro & !(1 << 19) }
}

/// La del núcleo de `cpu`, donde cada uno tiene su sensor (Intel).
pub fn del_nucleo_mc(cpu: usize) -> Option<i32> {
    let Fuente::Intel(_, maximo) = FUENTE.intentar_obtener()? else { return None };
    let v = msr::leer(cpu, TERMICO_ESTADO).ok()?;
    (v & LECTURA_VALIDA != 0).then(|| (maximo - ((v >> 16) & 0x7F) as i32) * 1000)
}

/// Temperatura del procesador en milésimas de grado Celsius (en AMD, Tctl).
/// Lee el hardware como mucho cada 100 ms.
pub fn temperatura_mc() -> Result<i32, Error> {
    let ahora = crate::reloj::monotonico();
    let ultima = ULTIMA_MC.load(Ordering::Relaxed);
    if ultima != SIN_LECTURA && ahora.saturating_sub(ULTIMO_INSTANTE.load(Ordering::Relaxed)) < VIGENCIA_NS {
        return Ok(ultima);
    }
    let mc = leer_sensor()?;
    ULTIMA_MC.store(mc, Ordering::Relaxed);
    ULTIMO_INSTANTE.store(ahora, Ordering::Relaxed);
    Ok(mc)
}
