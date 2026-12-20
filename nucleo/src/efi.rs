//! Servicios de ejecución de UEFI: `ResetSystem` como respaldo del reinicio y
//! del apagado. Declaración: `docs/declaraciones/efi.md`.
//!
//! El cargador mapea las regiones de ejecución del firmware en la zona EFI de
//! la mitad alta (W^X), llama a `SetVirtualAddressMap` y deja en
//! `InfoArranque.tabla_sistema_efi` la dirección virtual nueva de la tabla del
//! sistema. La tabla maestra copia esa zona como el resto de la mitad alta,
//! así que se ve igual en todos los espacios.
//!
//! # Orden
//! `iniciar(info)` después de `memoria::iniciar` (lee la zona EFI a través de
//! la tabla maestra) y antes de `memoria::liberar_datos_arranque` (lee
//! `InfoArranque`). Valida firma y CRC32 de la tabla del sistema y de la de
//! servicios de ejecución, y copia la entrada de `ResetSystem`. Sin servicios
//! de ejecución, `reiniciar` y `apagar` devuelven `NoSoportado`.
//!
//! # La llamada
//! Convención de Microsoft x64 (`extern "efiapi"`): Rust guarda lo que esa
//! convención no conserva y deja la pila alineada con su espacio de
//! resguardo. Se llama con las interrupciones apagadas, una CPU a la vez, con
//! la tabla maestra en CR3 y el estado vectorial en sus valores iniciales
//! (FCW 0x037F, MXCSR 0x1F80), como pide UEFI. El núcleo no usa registros
//! vectoriales; los que tenía el hilo de usuario de esta CPU se pierden, así
//! que solo se llama en caminos que no vuelven a modo usuario (el reinicio y
//! el apagado de `energia`). No escribe en el registro del núcleo: se usa con
//! las demás CPU detenidas, y su candado pudo quedar tomado.

use core::arch::asm;
use core::convert::Infallible;
use core::sync::atomic::{AtomicBool, Ordering};

use comun::arranque::InfoArranque;
use comun::arranque::disposicion::{ZONA_EFI_FIN, ZONA_EFI_INICIO};
use comun::llamadas::Error;

use crate::cpu::registros;
use crate::memoria::paginas::{Permisos, raiz_nucleo, traducir_en};
use crate::memoria::{DirVirtual, PAGINA, alinear_abajo};
use crate::sinc::Una;

/// Firma de la tabla del sistema: "IBI SYST".
const FIRMA_TABLA_SISTEMA: u64 = u64::from_le_bytes(*b"IBI SYST");
/// Firma de la tabla de servicios de ejecución: "RUNTSERV".
const FIRMA_SERVICIOS_EJECUCION: u64 = u64::from_le_bytes(*b"RUNTSERV");

/// Cabecera de una tabla de UEFI: firma (0), revisión (8), tamaño (12),
/// CRC32 (16) y reservado (20).
const CABECERA_TAMANO: u32 = 24;
const CABECERA_REVISION: u64 = 8;
const CABECERA_TAMANO_TABLA: u64 = 12;
const CABECERA_CRC: usize = 16;

/// `EFI_SYSTEM_TABLE.RuntimeServices`.
const SISTEMA_SERVICIOS_EJECUCION: u64 = 88;
/// Tamaño mínimo de la tabla del sistema (hasta `ConfigurationTable`).
const SISTEMA_MINIMO: u32 = 120;
/// `EFI_RUNTIME_SERVICES.ResetSystem`.
const SERVICIOS_REINICIAR_SISTEMA: u64 = 104;
/// Tamaño mínimo de la tabla de servicios de ejecución (hasta `ResetSystem`).
const SERVICIOS_MINIMO: u32 = 112;
/// Tope del tamaño de cabecera que se acepta: una tabla mayor no es de UEFI.
const TABLA_MAXIMA: u32 = 4096;

/// `EFI_RESET_TYPE`.
const REINICIO_FRIO: u32 = 0;
const REINICIO_CALIENTE: u32 = 1;
const APAGADO: u32 = 2;
/// `EFI_SUCCESS`, el estado que acompaña a un reinicio normal.
const EXITO: usize = 0;

/// Estado vectorial que UEFI espera al llamarlo.
const MXCSR_INICIAL: u32 = 0x1F80;

/// `ResetSystem(ResetType, ResetStatus, DataSize, ResetData)`. No debería volver.
type ReiniciarSistema = unsafe extern "efiapi" fn(u32, usize, usize, *const u8);

/// Lo que se copió de las tablas del firmware.
struct Servicios {
    reiniciar_sistema: ReiniciarSistema,
}

static SERVICIOS: Una<Servicios> = Una::new();
/// Una llamada al firmware en curso: los servicios de ejecución no admiten
/// dos a la vez.
static EN_USO: AtomicBool = AtomicBool::new(false);

/// CRC32 de UEFI (el de IEEE 802.3, polinomio reflejado 0xEDB88320).
fn crc32(bytes: impl Iterator<Item = u8>) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mascara = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mascara);
        }
    }
    !crc
}

/// ¿Está `[inicio, inicio + largo)` en la zona EFI y mapeado en la tabla
/// maestra, página por página?
fn legible(inicio: u64, largo: u64) -> bool {
    let Some(fin) = inicio.checked_add(largo) else {
        return false;
    };
    if largo == 0 || inicio < ZONA_EFI_INICIO || fin > ZONA_EFI_FIN {
        return false;
    }
    let raiz = raiz_nucleo();
    let mut pagina = alinear_abajo(inicio, PAGINA);
    while pagina < fin {
        if traducir_en(raiz, DirVirtual(pagina)).is_none() {
            return false;
        }
        pagina += PAGINA;
    }
    true
}

/// Lee un número de una tabla ya comprobada con `legible`.
///
/// # Seguridad
/// `[direccion, direccion + size_of::<T>())` es legible.
unsafe fn leer<T: Copy>(direccion: u64) -> T {
    // SEGURIDAD: lo garantiza quien llama; la lectura no exige alineación.
    unsafe { (direccion as *const T).read_unaligned() }
}

/// Valida una tabla de UEFI en `direccion` (zona EFI): legible, firma, tamaño
/// entre `minimo` y `TABLA_MAXIMA`, y CRC32 del tamaño de la cabecera con el
/// campo del CRC en cero. Devuelve su revisión.
fn validar_tabla(nombre: &str, direccion: u64, firma: u64, minimo: u32) -> Result<u32, Error> {
    if !legible(direccion, u64::from(CABECERA_TAMANO)) {
        crate::error!("efi: la {} en {:#x} no está mapeada en la zona EFI", nombre, direccion);
        return Err(Error::FormatoInvalido);
    }
    // SEGURIDAD: la cabecera es legible (comprobado arriba).
    let (firma_leida, revision, tamano) = unsafe {
        (
            leer::<u64>(direccion),
            leer::<u32>(direccion + CABECERA_REVISION),
            leer::<u32>(direccion + CABECERA_TAMANO_TABLA),
        )
    };
    if firma_leida != firma {
        crate::error!("efi: la {} en {:#x} tiene firma {:#018x}, no {:#018x}", nombre, direccion, firma_leida, firma);
        return Err(Error::FormatoInvalido);
    }
    if !(minimo..=TABLA_MAXIMA).contains(&tamano) || !legible(direccion, u64::from(tamano)) {
        crate::error!(
            "efi: la {} en {:#x} declara {} bytes (se esperan de {} a {}, todos mapeados)",
            nombre,
            direccion,
            tamano,
            minimo,
            TABLA_MAXIMA
        );
        return Err(Error::FormatoInvalido);
    }
    // SEGURIDAD: los `tamano` bytes son legibles (comprobado arriba) y nadie
    // escribe las tablas del firmware mientras no se lo llama.
    let bytes = unsafe { core::slice::from_raw_parts(direccion as *const u8, tamano as usize) };
    let guardado = u32::from_le_bytes([
        bytes[CABECERA_CRC],
        bytes[CABECERA_CRC + 1],
        bytes[CABECERA_CRC + 2],
        bytes[CABECERA_CRC + 3],
    ]);
    let calculado = crc32(
        bytes
            .iter()
            .enumerate()
            .map(|(i, &b)| if (CABECERA_CRC..CABECERA_CRC + 4).contains(&i) { 0 } else { b }),
    );
    if calculado != guardado {
        crate::error!(
            "efi: la {} en {:#x} tiene CRC32 {:#010x} y debería ser {:#010x}",
            nombre,
            direccion,
            guardado,
            calculado
        );
        return Err(Error::FormatoInvalido);
    }
    Ok(revision)
}

/// Valida las tablas que dejó el cargador y copia la entrada de
/// `ResetSystem`. Ver el orden en la documentación del módulo.
pub fn iniciar(info: &InfoArranque) -> Result<(), Error> {
    let sistema = info.tabla_sistema_efi;
    if sistema == 0 {
        crate::aviso!("efi: el cargador no dejó servicios de ejecución; reinicio y apagado sin UEFI");
        return Err(Error::NoSoportado);
    }
    let revision = validar_tabla("tabla del sistema", sistema, FIRMA_TABLA_SISTEMA, SISTEMA_MINIMO)?;
    // SEGURIDAD: la tabla del sistema es legible y mide al menos `SISTEMA_MINIMO` bytes.
    let servicios = unsafe { leer::<u64>(sistema + SISTEMA_SERVICIOS_EJECUCION) };
    validar_tabla("tabla de servicios de ejecución", servicios, FIRMA_SERVICIOS_EJECUCION, SERVICIOS_MINIMO)?;
    // SEGURIDAD: la tabla de servicios es legible y mide al menos `SERVICIOS_MINIMO` bytes.
    let entrada = unsafe { leer::<u64>(servicios + SERVICIOS_REINICIAR_SISTEMA) };
    let ejecutable = entrada >= ZONA_EFI_INICIO
        && entrada < ZONA_EFI_FIN
        && traducir_en(raiz_nucleo(), DirVirtual(entrada)).is_some_and(|(_, p, _)| p.contiene(Permisos::EJECUTAR));
    if !ejecutable {
        crate::error!("efi: ResetSystem en {:#x} no es código ejecutable de la zona EFI", entrada);
        return Err(Error::FormatoInvalido);
    }
    // SEGURIDAD: `entrada` no es 0 (está en la zona EFI), apunta a una página
    // ejecutable del firmware y es la entrada de `ResetSystem` que publica la
    // tabla de servicios validada, con la firma de `ReiniciarSistema`.
    let reiniciar_sistema = unsafe { core::mem::transmute::<usize, ReiniciarSistema>(entrada as usize) };
    if SERVICIOS.iniciar(Servicios { reiniciar_sistema }).is_err() {
        return Err(Error::YaExiste);
    }
    crate::info!(
        "efi: servicios de ejecución de UEFI {}.{} listos (tabla del sistema en {:#x}, ResetSystem en {:#x})",
        revision >> 16,
        revision & 0xFFFF,
        sistema,
        entrada
    );
    Ok(())
}

/// ¿Hay servicios de ejecución para reiniciar y apagar?
pub fn disponible() -> bool {
    SERVICIOS.esta_iniciada()
}

/// Llama a `ResetSystem(tipo)`. Solo vuelve si no hay servicios, si ya hay
/// una llamada en curso o si el firmware volvió (`Hardware`).
fn restablecer(tipo: u32) -> Result<Infallible, Error> {
    let servicios = SERVICIOS.intentar_obtener().ok_or(Error::NoSoportado)?;
    if EN_USO.swap(true, Ordering::Acquire) {
        return Err(Error::Ocupado);
    }
    let interrupciones = registros::apagar_interrupciones();
    let cr3_previo = registros::leer_cr3();
    let mxcsr = MXCSR_INICIAL;
    // SEGURIDAD: la tabla maestra mapea el núcleo entero (código, esta pila,
    // sus datos) y la zona EFI; se carga con PCID 0, que es siempre el suyo
    // (`pcid::ID_NUCLEO`), vaciando sus entradas no globales, como cualquier
    // carga de la maestra que pida vaciar. FNINIT y LDMXCSR solo dejan el estado
    // vectorial en sus valores iniciales (el núcleo no lo usa; el del hilo de
    // usuario se pierde, ver el módulo). `reiniciar_sistema` se validó en
    // `iniciar`; las interrupciones están apagadas y `EN_USO` impide otra
    // llamada a la vez. Si el firmware vuelve, se restaura la CR3 de antes
    // (sin el bit 63, vacía las entradas no globales de su PCID: correcto).
    unsafe {
        registros::escribir_cr3(raiz_nucleo().0);
        asm!(
            "fninit",
            "ldmxcsr dword ptr [{}]",
            in(reg) &raw const mxcsr,
            options(readonly, nostack, preserves_flags)
        );
        (servicios.reiniciar_sistema)(tipo, EXITO, 0, core::ptr::null());
        registros::escribir_cr3(cr3_previo);
    }
    registros::restaurar_interrupciones(interrupciones);
    EN_USO.store(false, Ordering::Release);
    Err(Error::Hardware)
}

/// Reinicia con `ResetSystem` (frío si `frio`, caliente si no). Si vuelve, el
/// firmware no reinició: `NoSoportado` (sin servicios), `Ocupado` (otra
/// llamada en curso) o `Hardware` (`ResetSystem` volvió). El estado vectorial
/// del hilo de usuario de esta CPU se pierde.
pub fn reiniciar(frio: bool) -> Result<Infallible, Error> {
    restablecer(if frio { REINICIO_FRIO } else { REINICIO_CALIENTE })
}

/// Apaga con `ResetSystem(EfiResetShutdown)`. Vuelve como `reiniciar`.
pub fn apagar() -> Result<Infallible, Error> {
    restablecer(APAGADO)
}
