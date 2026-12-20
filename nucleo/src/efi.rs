//! Servicios de ejecución de UEFI: `ResetSystem` como respaldo del reinicio y
//! del apagado, y las variables del firmware (NVRAM) para los programas.
//! Declaración: `docs/declaraciones/efi.md`.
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
//! servicios de ejecución, y copia las entradas de `ResetSystem` y de las
//! variables. Sin servicios de ejecución, todo devuelve `NoSoportado`.
//!
//! # La llamada
//! Convención de Microsoft x64 (`extern "efiapi"`): Rust guarda lo que esa
//! convención no conserva y deja la pila alineada con su espacio de
//! resguardo. Se llama con las interrupciones apagadas, una CPU a la vez, con
//! la tabla maestra en CR3 y el estado vectorial en sus valores iniciales
//! (FCW 0x037F, MXCSR 0x1F80), como pide UEFI.
//!
//! - `ResetSystem` (`restablecer`): el estado vectorial del hilo de usuario
//!   de esta CPU se pierde, así que solo se llama en caminos que no vuelven a
//!   modo usuario (el reinicio y el apagado de `energia`). No escribe en el
//!   registro del núcleo: se usa con las demás CPU detenidas, y su candado
//!   pudo quedar tomado.
//! - Variables (`con_firmware`): vuelven a modo usuario, así que el estado
//!   vectorial del hilo se guarda antes y se restaura después
//!   (`tareas::con_area_vectorial`). Corren en una pila propia de
//!   `TAMANO_PILA` bytes y de a un hilo por vez (`TURNO`, que duerme). Los
//!   datos van y vienen en búferes del núcleo: con la tabla maestra en CR3 la
//!   memoria de usuario no está mapeada, y el firmware nunca la ve.

use core::arch::asm;
use core::convert::Infallible;
use core::sync::atomic::{AtomicBool, Ordering};

use alloc::vec::Vec;

use comun::arranque::InfoArranque;
use comun::arranque::disposicion::{ZONA_EFI_FIN, ZONA_EFI_INICIO};
use comun::llamadas::{Error, GuidEfi, InfoVariablesEfi, variable_efi};

use crate::cpu::registros;
use crate::memoria::paginas::{Permisos, raiz_nucleo, traducir_en};
use crate::memoria::{DirVirtual, PAGINA, alinear_abajo};
use crate::sinc::{Cerrojo, Una};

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
/// `EFI_RUNTIME_SERVICES.GetVariable`, `GetNextVariableName` y `SetVariable`
/// (dentro del mínimo de arriba).
const SERVICIOS_LEER_VARIABLE: u64 = 72;
const SERVICIOS_SIGUIENTE_VARIABLE: u64 = 80;
const SERVICIOS_ESCRIBIR_VARIABLE: u64 = 88;
/// `EFI_RUNTIME_SERVICES.QueryVariableInfo`: existe desde UEFI 2.0 y si la
/// tabla mide al menos `SERVICIOS_CON_INFO` bytes.
const SERVICIOS_INFO_VARIABLES: u64 = 128;
const SERVICIOS_CON_INFO: u32 = 136;
const REVISION_CON_INFO: u32 = 2 << 16;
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
/// `GetVariable(VariableName, VendorGuid, Attributes, DataSize, Data) -> EFI_STATUS`.
type LeerVariable = unsafe extern "efiapi" fn(*const u16, *const GuidEfi, *mut u32, *mut usize, *mut u8) -> usize;
/// `GetNextVariableName(VariableNameSize, VariableName, VendorGuid) -> EFI_STATUS`.
type SiguienteVariable = unsafe extern "efiapi" fn(*mut usize, *mut u16, *mut GuidEfi) -> usize;
/// `SetVariable(VariableName, VendorGuid, Attributes, DataSize, Data) -> EFI_STATUS`.
type EscribirVariable = unsafe extern "efiapi" fn(*const u16, *const GuidEfi, u32, usize, *const u8) -> usize;
/// `QueryVariableInfo(Attributes, MaximumVariableStorageSize,
/// RemainingVariableStorageSize, MaximumVariableSize) -> EFI_STATUS`.
type InfoVariables = unsafe extern "efiapi" fn(u32, *mut u64, *mut u64, *mut u64) -> usize;

/// `EFI_STATUS`: el bit alto marca error; el resto es el código.
const ESTADO_ERROR: usize = 1 << 63;
const ESTADO_PARAMETRO_INVALIDO: usize = ESTADO_ERROR | 2;
const ESTADO_NO_SOPORTADO: usize = ESTADO_ERROR | 3;
const ESTADO_BUFER_CHICO: usize = ESTADO_ERROR | 5;
const ESTADO_ERROR_APARATO: usize = ESTADO_ERROR | 7;
const ESTADO_PROTEGIDO: usize = ESTADO_ERROR | 8;
const ESTADO_SIN_RECURSOS: usize = ESTADO_ERROR | 9;
const ESTADO_NO_ENCONTRADO: usize = ESTADO_ERROR | 14;
const ESTADO_ACCESO_NEGADO: usize = ESTADO_ERROR | 15;
const ESTADO_VIOLACION_SEGURIDAD: usize = ESTADO_ERROR | 26;

/// Pila propia de las llamadas a las variables: 64 KiB, más de lo que usa
/// cualquier servicio de variables y sin depender de cuánto queda en la pila
/// del hilo.
const TAMANO_PILA: usize = 64 * 1024;

/// Entradas de las variables, ya validadas.
struct Variables {
    leer: LeerVariable,
    siguiente: SiguienteVariable,
    escribir: EscribirVariable,
    /// Solo si el firmware es UEFI 2.0 o posterior y la tabla llega al campo.
    info: Option<InfoVariables>,
}

/// Lo que se copió de las tablas del firmware.
struct Servicios {
    reiniciar_sistema: ReiniciarSistema,
    /// `None` si alguna entrada de variables no era código de la zona EFI.
    variables: Option<Variables>,
}

static SERVICIOS: Una<Servicios> = Una::new();
/// Los servicios dejaron de valer (la máquina se restauró desde una imagen
/// de hibernación y el firmware no aceptó el mismo mapa virtual): desde
/// entonces todo responde como si no los hubiera.
static PERDIDOS: AtomicBool = AtomicBool::new(false);

fn servicios() -> Option<&'static Servicios> {
    if PERDIDOS.load(Ordering::Acquire) {
        return None;
    }
    SERVICIOS.intentar_obtener()
}

/// Deja de usar los servicios de ejecución para siempre (ver `PERDIDOS`).
pub fn olvidar_servicios() {
    if !PERDIDOS.swap(true, Ordering::AcqRel) && SERVICIOS.esta_iniciada() {
        crate::aviso!("efi: los servicios de ejecución de UEFI ya no valen; se dejan de usar");
    }
}
/// Una llamada al firmware en curso: los servicios de ejecución no admiten
/// dos a la vez.
static EN_USO: AtomicBool = AtomicBool::new(false);
/// Turno de las llamadas a las variables: el hilo que llega mientras otro
/// llama duerme hasta que termine, en vez de recibir `Ocupado`.
static TURNO: Cerrojo<()> = Cerrojo::new(());
/// Pila de las llamadas a las variables (la usa solo quien tiene `EN_USO`).
static PILA: Una<PilaFirmware> = Una::new();

/// Memoria de la pila del firmware, alineada a 16 bytes.
struct PilaFirmware {
    memoria: Vec<u128>,
}

impl PilaFirmware {
    fn nueva() -> Result<PilaFirmware, Error> {
        let cantidad = TAMANO_PILA / core::mem::size_of::<u128>();
        let mut memoria = Vec::new();
        memoria.try_reserve_exact(cantidad).map_err(|_| Error::SinMemoria)?;
        memoria.resize(cantidad, 0);
        Ok(PilaFirmware { memoria })
    }

    /// Dirección siguiente a la más alta (alineada a 16): donde empieza a crecer.
    fn tope(&self) -> usize {
        self.memoria.as_ptr() as usize + self.memoria.len() * core::mem::size_of::<u128>()
    }
}

/// GUID alineado a 8 bytes, como pide UEFI para los que recibe.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct GuidAlineado(GuidEfi);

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

/// ¿Es `entrada` una dirección de código ejecutable de la zona EFI?
fn ejecutable(entrada: u64) -> bool {
    (ZONA_EFI_INICIO..ZONA_EFI_FIN).contains(&entrada)
        && traducir_en(raiz_nucleo(), DirVirtual(entrada)).is_some_and(|(_, p, _)| p.contiene(Permisos::EJECUTAR))
}

/// Lee la entrada en `desplazamiento` de la tabla de servicios y comprueba
/// que sea código de la zona EFI; si no, lo dice en el registro.
///
/// # Seguridad
/// La tabla de servicios en `servicios` es legible hasta `desplazamiento + 8`.
unsafe fn entrada_en(servicios: u64, desplazamiento: u64, nombre: &str) -> Option<u64> {
    // SEGURIDAD: lo garantiza quien llama.
    let entrada = unsafe { leer::<u64>(servicios + desplazamiento) };
    if ejecutable(entrada) {
        Some(entrada)
    } else {
        crate::error!("efi: {} en {:#x} no es código ejecutable de la zona EFI", nombre, entrada);
        None
    }
}

/// Copia las entradas de las variables de una tabla de servicios validada de
/// `tamano` bytes y revisión `revision`. `None` si alguna de las tres
/// obligatorias no es código de la zona EFI.
///
/// # Seguridad
/// La tabla de servicios es legible y mide `tamano >= SERVICIOS_MINIMO` bytes.
unsafe fn copiar_variables(servicios: u64, tamano: u32, revision: u32) -> Option<Variables> {
    // SEGURIDAD (las cuatro lecturas): los tres primeros campos están dentro
    // de `SERVICIOS_MINIMO`; `QueryVariableInfo` solo se lee si la tabla
    // mide al menos `SERVICIOS_CON_INFO` bytes.
    let leer = unsafe { entrada_en(servicios, SERVICIOS_LEER_VARIABLE, "GetVariable") }?;
    let siguiente = unsafe { entrada_en(servicios, SERVICIOS_SIGUIENTE_VARIABLE, "GetNextVariableName") }?;
    let escribir = unsafe { entrada_en(servicios, SERVICIOS_ESCRIBIR_VARIABLE, "SetVariable") }?;
    let info = if revision >= REVISION_CON_INFO && tamano >= SERVICIOS_CON_INFO {
        unsafe { entrada_en(servicios, SERVICIOS_INFO_VARIABLES, "QueryVariableInfo") }
    } else {
        None
    };
    // SEGURIDAD: cada entrada no es 0 (está en la zona EFI), apunta a una
    // página ejecutable del firmware y es la que publica la tabla de
    // servicios validada para ese servicio, con su firma de UEFI.
    unsafe {
        Some(Variables {
            leer: core::mem::transmute::<usize, LeerVariable>(leer as usize),
            siguiente: core::mem::transmute::<usize, SiguienteVariable>(siguiente as usize),
            escribir: core::mem::transmute::<usize, EscribirVariable>(escribir as usize),
            info: info.map(|e| core::mem::transmute::<usize, InfoVariables>(e as usize)),
        })
    }
}

/// Valida las tablas que dejó el cargador y copia las entradas de
/// `ResetSystem` y de las variables. Ver el orden en la documentación del
/// módulo.
pub fn iniciar(info: &InfoArranque) -> Result<(), Error> {
    let sistema = info.tabla_sistema_efi;
    if sistema == 0 {
        crate::aviso!("efi: el cargador no dejó servicios de ejecución; reinicio y apagado sin UEFI, sin variables");
        return Err(Error::NoSoportado);
    }
    let revision = validar_tabla("tabla del sistema", sistema, FIRMA_TABLA_SISTEMA, SISTEMA_MINIMO)?;
    // SEGURIDAD: la tabla del sistema es legible y mide al menos `SISTEMA_MINIMO` bytes.
    let servicios = unsafe { leer::<u64>(sistema + SISTEMA_SERVICIOS_EJECUCION) };
    let revision_servicios =
        validar_tabla("tabla de servicios de ejecución", servicios, FIRMA_SERVICIOS_EJECUCION, SERVICIOS_MINIMO)?;
    // SEGURIDAD: la tabla de servicios es legible y su cabecera también.
    let tamano_servicios = unsafe { leer::<u32>(servicios + CABECERA_TAMANO_TABLA) };
    // SEGURIDAD: la tabla de servicios es legible y mide al menos `SERVICIOS_MINIMO` bytes.
    let entrada = unsafe { entrada_en(servicios, SERVICIOS_REINICIAR_SISTEMA, "ResetSystem") }
        .ok_or(Error::FormatoInvalido)?;
    // SEGURIDAD: `entrada` no es 0 (está en la zona EFI), apunta a una página
    // ejecutable del firmware y es la entrada de `ResetSystem` que publica la
    // tabla de servicios validada, con la firma de `ReiniciarSistema`.
    let reiniciar_sistema = unsafe { core::mem::transmute::<usize, ReiniciarSistema>(entrada as usize) };
    // SEGURIDAD: tabla validada de `tamano_servicios >= SERVICIOS_MINIMO` bytes.
    let mut variables = unsafe { copiar_variables(servicios, tamano_servicios, revision_servicios) };
    if variables.is_some() {
        match PilaFirmware::nueva() {
            Ok(pila) => {
                if PILA.iniciar(pila).is_err() {
                    return Err(Error::YaExiste);
                }
            }
            Err(e) => {
                crate::error!("efi: sin memoria para la pila de las variables ({} bytes): {:?}", TAMANO_PILA, e);
                variables = None;
            }
        }
    }
    let hay_variables = variables.is_some();
    let hay_info = variables.as_ref().is_some_and(|v| v.info.is_some());
    if SERVICIOS.iniciar(Servicios { reiniciar_sistema, variables }).is_err() {
        return Err(Error::YaExiste);
    }
    crate::info!(
        "efi: servicios de ejecución de UEFI {}.{} listos (tabla del sistema en {:#x}, ResetSystem en {:#x}, variables {}, QueryVariableInfo {})",
        revision >> 16,
        revision & 0xFFFF,
        sistema,
        entrada,
        if hay_variables { "sí" } else { "no" },
        if hay_info { "sí" } else { "no" }
    );
    Ok(())
}

/// ¿Hay servicios de ejecución para reiniciar y apagar?
pub fn disponible() -> bool {
    servicios().is_some()
}

/// Llama a `ResetSystem(tipo)`. Solo vuelve si no hay servicios, si ya hay
/// una llamada en curso o si el firmware volvió (`Hardware`).
fn restablecer(tipo: u32) -> Result<Infallible, Error> {
    let servicios = servicios().ok_or(Error::NoSoportado)?;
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

// --- Variables (NVRAM) -------------------------------------------------------

/// Nombre de una variable listo para el firmware: unidades UTF-16 con el 0
/// final, sin ningún 0 en medio.
pub struct NombreEfi {
    unidades: Vec<u16>,
}

impl NombreEfi {
    /// Arma el nombre desde sus unidades sin el 0 final: no vacío, de hasta
    /// `variable_efi::MAX_NOMBRE` unidades y sin 0 en medio
    /// (`ArgumentoInvalido`, o `FueraDeRango` si es largo).
    pub fn nuevo(unidades: &[u16]) -> Result<NombreEfi, Error> {
        if unidades.len() > variable_efi::MAX_NOMBRE {
            return Err(Error::FueraDeRango);
        }
        if unidades.is_empty() || unidades.contains(&0) {
            return Err(Error::ArgumentoInvalido);
        }
        let mut con_cero = Vec::new();
        con_cero.try_reserve_exact(unidades.len() + 1).map_err(|_| Error::SinMemoria)?;
        con_cero.extend_from_slice(unidades);
        con_cero.push(0);
        Ok(NombreEfi { unidades: con_cero })
    }

    /// Unidades sin el 0 final.
    pub fn unidades(&self) -> &[u16] {
        &self.unidades[..self.unidades.len() - 1]
    }

    fn puntero(&self) -> *const u16 {
        self.unidades.as_ptr()
    }
}

/// Lo que devuelve `leer_variable`.
pub enum LecturaVariable {
    /// Los datos y los atributos de la variable.
    Datos(Vec<u8>, u32),
    /// No cupo en la capacidad pedida: el tamaño de los datos.
    NoCabe(usize),
}

/// Búfer del núcleo de `largo` bytes en cero (al menos uno, para que el
/// firmware reciba siempre una dirección válida).
fn bufer(largo: usize) -> Result<Vec<u8>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(largo.max(1)).map_err(|_| Error::SinMemoria)?;
    v.resize(largo.max(1), 0);
    Ok(v)
}

/// Llama a `pedido` en la pila de las variables con interrupciones apagadas,
/// la tabla maestra en CR3 y el estado vectorial inicial; antes guarda el
/// estado vectorial del hilo y después lo restaura (el hilo vuelve a modo
/// usuario con sus registros intactos). De a un hilo por vez (`TURNO`).
/// `NoSoportado` sin variables; `Ocupado` si `restablecer` está en curso.
///
/// Zona protegida (`efi.rs#con_firmware`): ver la declaración.
fn con_firmware<R>(pedido: impl FnOnce(&Variables) -> R) -> Result<R, Error> {
    let variables = servicios().and_then(|s| s.variables.as_ref()).ok_or(Error::NoSoportado)?;
    let pila = PILA.intentar_obtener().ok_or(Error::NoSoportado)?;
    let _turno = TURNO.lock();
    if EN_USO.swap(true, Ordering::Acquire) {
        return Err(Error::Ocupado);
    }
    // `con_area_vectorial` apaga las interrupciones, guarda el estado
    // vectorial del hilo en su área, corre esto y lo restaura.
    let resultado = crate::tareas::con_area_vectorial(|_area| {
        let cr3_previo = registros::leer_cr3();
        let mxcsr = MXCSR_INICIAL;
        // SEGURIDAD: la tabla maestra mapea el núcleo entero (código, la pila
        // del hilo, la de las variables, el montón con los búferes) y la zona
        // EFI; se carga con PCID 0, el suyo, como en `restablecer`. FNINIT y
        // LDMXCSR solo dejan el estado vectorial en sus valores iniciales: el
        // del hilo ya está guardado en su área y se restaura al salir.
        unsafe {
            registros::escribir_cr3(raiz_nucleo().0);
            asm!(
                "fninit",
                "ldmxcsr dword ptr [{}]",
                in(reg) &raw const mxcsr,
                options(readonly, nostack, preserves_flags)
            );
        }
        let resultado = en_pila(pila.tope(), || pedido(variables));
        // SEGURIDAD: la CR3 de antes es la del espacio del hilo, que mapea el
        // núcleo igual; sin el bit 63 vacía las entradas no globales de su PCID.
        unsafe { registros::escribir_cr3(cr3_previo) };
        resultado
    });
    EN_USO.store(false, Ordering::Release);
    Ok(resultado)
}

/// Ejecuta `f` en la pila que termina en `tope` y devuelve su resultado.
/// Solo la llama `con_firmware`, con `EN_USO` tomado: nadie más usa esa pila.
fn en_pila<R>(tope: usize, f: impl FnOnce() -> R) -> R {
    let mut funcion = Some(f);
    let mut resultado: Option<R> = None;
    let mut cuerpo = || {
        if let Some(f) = funcion.take() {
            resultado = Some(f());
        }
    };
    let mut dinamico: &mut dyn FnMut() = &mut cuerpo;

    extern "C" fn trampolin(dato: *mut u8) {
        // SEGURIDAD: `dato` es la dirección de `dinamico`, que vive en el
        // marco de `en_pila` durante toda la llamada y nadie más usa.
        let f = unsafe { &mut *dato.cast::<&mut dyn FnMut()>() };
        f();
    }

    // SEGURIDAD: `tope` es el final de la pila de las variables (memoria del
    // montón escribible, alineada a 16, que vive para siempre en `PILA`) y
    // quien llama tiene `EN_USO`, así que nadie más la usa. Se guarda rsp en
    // r12 (preservado por la convención, así que `trampolin` lo devuelve
    // intacto), se cambia de pila, se llama con rsp alineado a 16 antes del
    // `call` y se restaura rsp. r12 se declara como salida para que el
    // compilador no ponga ahí ninguna entrada; lo que la llamada puede romper
    // lo cubre `clobber_abi`.
    //
    // El firmware corre con la pila sombra del núcleo apagada (no promete
    // respetarla; I-022): `sin_pila_sombra` la apaga y la reanuda donde estaba.
    crate::cpu::pila_sombra::sin_pila_sombra(|| unsafe {
        asm!(
            "mov r12, rsp",
            "mov rsp, {tope}",
            "call {funcion}",
            "mov rsp, r12",
            tope = in(reg) tope,
            funcion = in(reg) trampolin as extern "C" fn(*mut u8),
            in("rdi") (&raw mut dinamico).cast::<u8>(),
            out("r12") _,
            clobber_abi("C"),
        );
    });

    match resultado {
        Some(r) => r,
        None => panic!("efi: la llamada en la pila de las variables no terminó (invariante rota)"),
    }
}

/// Traduce un `EFI_STATUS` de error a `Error`. Lo que no es «no existe» ni
/// «no cabe» se dice en el registro con el código crudo del firmware
/// (D-035: completo).
fn error_de(estado: usize, servicio: &str, nombre: &[u16]) -> Error {
    let error = match estado {
        ESTADO_NO_ENCONTRADO => return Error::NoEncontrado,
        ESTADO_BUFER_CHICO => return Error::BuferChico,
        ESTADO_PARAMETRO_INVALIDO => Error::ArgumentoInvalido,
        ESTADO_NO_SOPORTADO => Error::NoSoportado,
        ESTADO_SIN_RECURSOS => Error::SinRecursos,
        ESTADO_PROTEGIDO | ESTADO_ACCESO_NEGADO | ESTADO_VIOLACION_SEGURIDAD => Error::SinDerechos,
        ESTADO_ERROR_APARATO => Error::Hardware,
        _ => Error::Hardware,
    };
    crate::aviso!(
        "efi: {}({}) devolvió EFI_STATUS {:#x} (código {}); va al programa como {:?}",
        servicio,
        TextoUtf16(nombre),
        estado,
        estado & !ESTADO_ERROR,
        error
    );
    error
}

/// Muestra un nombre UTF-16 en el registro (lo que no es UTF-16 válido, como �).
struct TextoUtf16<'a>(&'a [u16]);

impl core::fmt::Display for TextoUtf16<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for c in core::char::decode_utf16(self.0.iter().copied()) {
            core::fmt::Write::write_char(f, c.unwrap_or(core::char::REPLACEMENT_CHARACTER))?;
        }
        Ok(())
    }
}

/// `GetVariable`: lee hasta `capacidad` bytes (acotada a
/// `variable_efi::MAX_DATOS`). Si no cabe, `NoCabe` con el tamaño; si ese
/// tamaño pasa de `MAX_DATOS`, `FueraDeRango`.
pub fn leer_variable(nombre: &NombreEfi, guid: &GuidEfi, capacidad: usize) -> Result<LecturaVariable, Error> {
    let capacidad = capacidad.min(variable_efi::MAX_DATOS);
    let mut datos = bufer(capacidad)?;
    let guid = GuidAlineado(*guid);
    let mut atributos = 0u32;
    let mut largo = capacidad;
    let puntero = datos.as_mut_ptr();
    let estado = con_firmware(|v| {
        // SEGURIDAD: nombre terminado en 0, GUID alineado, atributos y largo
        // en la pila del hilo y `largo` bytes de datos en el montón: todo
        // mapeado en la tabla maestra y vivo durante la llamada.
        unsafe { (v.leer)(nombre.puntero(), &guid.0, &mut atributos, &mut largo, puntero) }
    })?;
    match estado {
        EXITO if largo <= capacidad => {
            datos.truncate(largo);
            Ok(LecturaVariable::Datos(datos, atributos))
        }
        EXITO => {
            crate::error!(
                "efi: GetVariable({}) dijo {} bytes en un búfer de {}",
                TextoUtf16(nombre.unidades()),
                largo,
                capacidad
            );
            Err(Error::Hardware)
        }
        ESTADO_BUFER_CHICO if largo > variable_efi::MAX_DATOS => Err(Error::FueraDeRango),
        ESTADO_BUFER_CHICO => Ok(LecturaVariable::NoCabe(largo)),
        _ => Err(error_de(estado, "GetVariable", nombre.unidades())),
    }
}

/// `SetVariable` con `atributos` (solo bits de `variable_efi::CONOCIDOS`) y
/// hasta `variable_efi::MAX_DATOS` bytes. Sin datos y sin `AGREGAR`, UEFI la
/// borra.
pub fn escribir_variable(nombre: &NombreEfi, guid: &GuidEfi, atributos: u32, datos: &[u8]) -> Result<(), Error> {
    if atributos & !variable_efi::CONOCIDOS != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    if datos.len() > variable_efi::MAX_DATOS {
        return Err(Error::FueraDeRango);
    }
    let guid = GuidAlineado(*guid);
    let respaldo = [0u8; 1];
    let puntero = if datos.is_empty() { respaldo.as_ptr() } else { datos.as_ptr() };
    let largo = datos.len();
    let estado = con_firmware(|v| {
        // SEGURIDAD: nombre terminado en 0, GUID alineado y `largo` bytes de
        // datos del núcleo, mapeados en la tabla maestra y vivos durante la
        // llamada; el firmware solo los lee.
        unsafe { (v.escribir)(nombre.puntero(), &guid.0, atributos, largo, puntero) }
    })?;
    if estado == EXITO { Ok(()) } else { Err(error_de(estado, "SetVariable", nombre.unidades())) }
}

/// Borra la variable: `SetVariable` sin atributos y sin datos.
pub fn borrar_variable(nombre: &NombreEfi, guid: &GuidEfi) -> Result<(), Error> {
    escribir_variable(nombre, guid, 0, &[])
}

/// `GetNextVariableName`: la variable que sigue a `anterior` (`None` = la
/// primera). Devuelve su nombre (sin el 0 final) y su GUID; `NoEncontrado`
/// al terminar. Un nombre de más de `variable_efi::MAX_NOMBRE` unidades da
/// `FueraDeRango`.
pub fn siguiente_variable(anterior: Option<(&NombreEfi, &GuidEfi)>) -> Result<(Vec<u16>, GuidEfi), Error> {
    let capacidad = variable_efi::MAX_NOMBRE + 1;
    let mut nombre: Vec<u16> = Vec::new();
    nombre.try_reserve_exact(capacidad).map_err(|_| Error::SinMemoria)?;
    nombre.resize(capacidad, 0);
    let mut guid = GuidAlineado(GuidEfi::default());
    if let Some((n, g)) = anterior {
        let con_cero = &n.unidades;
        nombre[..con_cero.len()].copy_from_slice(con_cero);
        guid.0 = *g;
    }
    let mut tamano = capacidad * 2;
    let puntero = nombre.as_mut_ptr();
    let estado = con_firmware(|v| {
        // SEGURIDAD: `tamano` bytes de nombre (terminado en 0) en el montón,
        // GUID alineado y tamaño en la pila del hilo: mapeados en la tabla
        // maestra y vivos durante la llamada.
        unsafe { (v.siguiente)(&mut tamano, puntero, &mut guid.0) }
    })?;
    match estado {
        EXITO => {
            let largo = nombre.iter().position(|&u| u == 0).ok_or_else(|| {
                crate::error!("efi: GetNextVariableName devolvió un nombre sin 0 final");
                Error::Hardware
            })?;
            if largo == 0 {
                crate::error!("efi: GetNextVariableName devolvió un nombre vacío");
                return Err(Error::Hardware);
            }
            nombre.truncate(largo);
            Ok((nombre, guid.0))
        }
        ESTADO_BUFER_CHICO => {
            crate::aviso!("efi: hay una variable con un nombre de {} bytes, más que el máximo que se acepta", tamano);
            Err(Error::FueraDeRango)
        }
        _ => {
            let previo = anterior.map_or(&[][..], |(n, _)| n.unidades());
            Err(error_de(estado, "GetNextVariableName", previo))
        }
    }
}

/// `QueryVariableInfo` para variables con `atributos`. `NoSoportado` si el
/// firmware no lo tiene (anterior a UEFI 2.0).
pub fn info_variables(atributos: u32) -> Result<InfoVariablesEfi, Error> {
    if atributos & !variable_efi::CONOCIDOS != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let mut info = InfoVariablesEfi::default();
    let estado = con_firmware(|v| {
        let funcion = v.info?;
        // SEGURIDAD: los tres campos de `info` están en la pila del hilo,
        // mapeada en la tabla maestra y viva durante la llamada.
        Some(unsafe {
            funcion(atributos, &mut info.almacen_maximo, &mut info.almacen_libre, &mut info.variable_maxima)
        })
    })?
    .ok_or(Error::NoSoportado)?;
    if estado == EXITO { Ok(info) } else { Err(error_de(estado, "QueryVariableInfo", &[])) }
}
