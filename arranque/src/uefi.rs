//! Definiciones propias de las tablas y protocolos de UEFI que usa el cargador
//! y envolturas finas de los servicios de arranque.
//!
//! Todas las funciones de UEFI usan la convención de llamada de Microsoft x64
//! (`extern "efiapi"`). Los desplazamientos de cada estructura están
//! comprobados al compilar contra la especificación.

use core::ffi::c_void;
use core::mem::offset_of;
use core::ptr::{null, null_mut};

pub type Estado = usize;
pub type Manija = *mut c_void;

pub const EXITO: Estado = 0;
const BIT_ERROR: Estado = 1 << 63;

pub const CARGA_ERROR: Estado = BIT_ERROR | 1;
pub const PARAMETRO_INVALIDO: Estado = BIT_ERROR | 2;
pub const NO_SOPORTADO: Estado = BIT_ERROR | 3;
pub const TAMANO_INCORRECTO: Estado = BIT_ERROR | 4;
pub const BUFFER_CORTO: Estado = BIT_ERROR | 5;
pub const NO_LISTO: Estado = BIT_ERROR | 6;
pub const ERROR_DISPOSITIVO: Estado = BIT_ERROR | 7;
pub const PROTEGIDO_CONTRA_ESCRITURA: Estado = BIT_ERROR | 8;
pub const SIN_RECURSOS: Estado = BIT_ERROR | 9;
pub const VOLUMEN_CORRUPTO: Estado = BIT_ERROR | 10;
pub const VOLUMEN_LLENO: Estado = BIT_ERROR | 11;
pub const SIN_MEDIO: Estado = BIT_ERROR | 12;
pub const MEDIO_CAMBIADO: Estado = BIT_ERROR | 13;
pub const NO_ENCONTRADO: Estado = BIT_ERROR | 14;
pub const ACCESO_DENEGADO: Estado = BIT_ERROR | 15;
pub const SIN_RESPUESTA: Estado = BIT_ERROR | 16;
pub const SIN_MAPEO: Estado = BIT_ERROR | 17;
pub const TIEMPO_AGOTADO: Estado = BIT_ERROR | 18;
pub const NO_INICIADO: Estado = BIT_ERROR | 19;
pub const YA_INICIADO: Estado = BIT_ERROR | 20;
pub const ABORTADO: Estado = BIT_ERROR | 21;
pub const ERROR_DE_PROTOCOLO: Estado = BIT_ERROR | 24;
pub const VERSION_INCOMPATIBLE: Estado = BIT_ERROR | 25;
pub const VIOLACION_DE_SEGURIDAD: Estado = BIT_ERROR | 26;
pub const ERROR_CRC: Estado = BIT_ERROR | 27;
pub const FIN_DE_MEDIO: Estado = BIT_ERROR | 28;
pub const FIN_DE_ARCHIVO: Estado = BIT_ERROR | 31;

/// Nombre estándar de un estado de UEFI.
pub fn nombre_estado(estado: Estado) -> &'static str {
    match estado {
        EXITO => "EFI_SUCCESS",
        CARGA_ERROR => "EFI_LOAD_ERROR",
        PARAMETRO_INVALIDO => "EFI_INVALID_PARAMETER",
        NO_SOPORTADO => "EFI_UNSUPPORTED",
        TAMANO_INCORRECTO => "EFI_BAD_BUFFER_SIZE",
        BUFFER_CORTO => "EFI_BUFFER_TOO_SMALL",
        NO_LISTO => "EFI_NOT_READY",
        ERROR_DISPOSITIVO => "EFI_DEVICE_ERROR",
        PROTEGIDO_CONTRA_ESCRITURA => "EFI_WRITE_PROTECTED",
        SIN_RECURSOS => "EFI_OUT_OF_RESOURCES",
        VOLUMEN_CORRUPTO => "EFI_VOLUME_CORRUPTED",
        VOLUMEN_LLENO => "EFI_VOLUME_FULL",
        SIN_MEDIO => "EFI_NO_MEDIA",
        MEDIO_CAMBIADO => "EFI_MEDIA_CHANGED",
        NO_ENCONTRADO => "EFI_NOT_FOUND",
        ACCESO_DENEGADO => "EFI_ACCESS_DENIED",
        SIN_RESPUESTA => "EFI_NO_RESPONSE",
        SIN_MAPEO => "EFI_NO_MAPPING",
        TIEMPO_AGOTADO => "EFI_TIMEOUT",
        NO_INICIADO => "EFI_NOT_STARTED",
        YA_INICIADO => "EFI_ALREADY_STARTED",
        ABORTADO => "EFI_ABORTED",
        ERROR_DE_PROTOCOLO => "EFI_PROTOCOL_ERROR",
        VERSION_INCOMPATIBLE => "EFI_INCOMPATIBLE_VERSION",
        VIOLACION_DE_SEGURIDAD => "EFI_SECURITY_VIOLATION",
        ERROR_CRC => "EFI_CRC_ERROR",
        FIN_DE_MEDIO => "EFI_END_OF_MEDIA",
        FIN_DE_ARCHIVO => "EFI_END_OF_FILE",
        e if e & BIT_ERROR != 0 => "estado de error desconocido",
        _ => "estado de aviso o desconocido",
    }
}

/// Identificador global único de UEFI.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid {
    pub a: u32,
    pub b: u16,
    pub c: u16,
    pub d: [u8; 8],
}

impl Guid {
    pub const fn nuevo(a: u32, b: u16, c: u16, d: [u8; 8]) -> Guid {
        Guid { a, b, c, d }
    }
}

pub const GUID_IMAGEN_CARGADA: Guid =
    Guid::nuevo(0x5B1B31A1, 0x9562, 0x11D2, [0x8E, 0x3F, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B]);
pub const GUID_SISTEMA_ARCHIVOS: Guid =
    Guid::nuevo(0x964E5B22, 0x6459, 0x11D2, [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B]);
pub const GUID_INFO_ARCHIVO: Guid =
    Guid::nuevo(0x09576E92, 0x6D3F, 0x11D2, [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B]);
pub const GUID_GRAFICOS: Guid =
    Guid::nuevo(0x9042A9DE, 0x23DC, 0x4A38, [0x96, 0xFB, 0x7A, 0xDE, 0xD0, 0x80, 0x51, 0x6A]);
pub const GUID_ACPI_2: Guid =
    Guid::nuevo(0x8868E871, 0xE4F1, 0x11D3, [0xBC, 0x22, 0x00, 0x80, 0xC7, 0x3C, 0x88, 0x81]);
pub const GUID_ACPI_1: Guid =
    Guid::nuevo(0xEB9D2D30, 0x2D88, 0x11D3, [0x9A, 0x16, 0x00, 0x90, 0x27, 0x3F, 0xC1, 0x4D]);
pub const GUID_SMBIOS_3: Guid =
    Guid::nuevo(0xF2FD1544, 0x9794, 0x4A2C, [0x99, 0x2E, 0xE5, 0xBB, 0xCF, 0x20, 0xE3, 0x94]);
pub const GUID_RNG: Guid =
    Guid::nuevo(0x3152BCA5, 0xEADE, 0x433D, [0x86, 0x2E, 0xC0, 0x1C, 0xDC, 0x29, 0x1F, 0x44]);
pub const GUID_TCG2: Guid =
    Guid::nuevo(0x607F766C, 0x7455, 0x42BE, [0x93, 0x0B, 0xE4, 0xD7, 0x6D, 0xB2, 0x72, 0x0F]);
/// EFI_DEVICE_PATH_PROTOCOL_GUID.
pub const GUID_RUTA_APARATO: Guid =
    Guid::nuevo(0x09576E91, 0x6D3F, 0x11D2, [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B]);
/// EFI_BLOCK_IO_PROTOCOL_GUID.
pub const GUID_BLOQUES: Guid =
    Guid::nuevo(0x964E5B21, 0x6459, 0x11D2, [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B]);
/// EFI_MEMORY_ATTRIBUTES_TABLE_GUID.
pub const GUID_ATRIBUTOS_MEMORIA: Guid =
    Guid::nuevo(0xDCFA911D, 0x26EB, 0x469F, [0xA2, 0x20, 0x38, 0xB7, 0xDC, 0x46, 0x12, 0x20]);

/// Firma de la tabla del sistema: "IBI SYST".
pub const FIRMA_TABLA_SISTEMA: u64 = 0x5453_5953_2049_4249;
/// Firma de la tabla de servicios de ejecución: "RUNTSERV".
pub const FIRMA_SERVICIOS_EJECUCION: u64 = 0x5652_4553_544E_5552;

/// Tipos de memoria de UEFI.
pub const MEM_CARGADOR_CODIGO: u32 = 1;
pub const MEM_CARGADOR_DATOS: u32 = 2;
pub const MEM_SERVICIOS_CODIGO: u32 = 3;
pub const MEM_SERVICIOS_DATOS: u32 = 4;
pub const MEM_EJECUCION_CODIGO: u32 = 5;
pub const MEM_EJECUCION_DATOS: u32 = 6;
pub const MEM_CONVENCIONAL: u32 = 7;
pub const MEM_INUTILIZABLE: u32 = 8;
pub const MEM_ACPI_RECUPERABLE: u32 = 9;
pub const MEM_ACPI_NVS: u32 = 10;
pub const MEM_MMIO: u32 = 11;
pub const MEM_MMIO_PUERTOS: u32 = 12;
pub const MEM_PERSISTENTE: u32 = 14;

/// Atributo EFI_MEMORY_RUNTIME.
pub const ATRIBUTO_EJECUCION: u64 = 1 << 63;
/// Atributo EFI_MEMORY_WB (la región admite caché de escritura diferida).
pub const ATRIBUTO_WB: u64 = 1 << 3;
/// Atributo EFI_MEMORY_XP (no ejecutar).
pub const ATRIBUTO_SIN_EJECUCION: u64 = 1 << 14;
/// Atributo EFI_MEMORY_RO (solo lectura).
pub const ATRIBUTO_SOLO_LECTURA: u64 = 1 << 17;

pub const RESERVA_CUALQUIERA: u32 = 0;
pub const RESERVA_HASTA: u32 = 1;
pub const RESERVA_EXACTA: u32 = 2;

pub const PAGINA: u64 = 4096;

#[repr(C)]
pub struct CabeceraTabla {
    pub firma: u64,
    pub revision: u32,
    pub tamano: u32,
    pub crc32: u32,
    pub reservado: u32,
}

#[repr(C)]
pub struct EntradaConfiguracion {
    pub guid: Guid,
    pub tabla: *mut c_void,
}

#[repr(C)]
pub struct SalidaTexto {
    pub reiniciar: unsafe extern "efiapi" fn(*mut SalidaTexto, bool) -> Estado,
    pub escribir: unsafe extern "efiapi" fn(*mut SalidaTexto, *const u16) -> Estado,
}

#[repr(C)]
pub struct TablaSistema {
    pub cabecera: CabeceraTabla,
    pub proveedor: *const u16,
    pub revision_firmware: u32,
    pub manija_entrada: Manija,
    pub entrada: *mut c_void,
    pub manija_salida: Manija,
    pub salida: *mut SalidaTexto,
    pub manija_error: Manija,
    pub error: *mut SalidaTexto,
    pub servicios_ejecucion: *mut ServiciosEjecucion,
    pub servicios_arranque: *mut ServiciosArranque,
    pub cantidad_configuracion: usize,
    pub configuracion: *mut EntradaConfiguracion,
}

#[repr(C)]
pub struct ServiciosArranque {
    pub cabecera: CabeceraTabla,
    _tpl: [usize; 2],
    pub reservar_paginas: unsafe extern "efiapi" fn(u32, u32, usize, *mut u64) -> Estado,
    pub liberar_paginas: unsafe extern "efiapi" fn(u64, usize) -> Estado,
    pub obtener_mapa_memoria:
        unsafe extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Estado,
    pub reservar_pool: unsafe extern "efiapi" fn(u32, usize, *mut *mut c_void) -> Estado,
    pub liberar_pool: unsafe extern "efiapi" fn(*mut c_void) -> Estado,
    _eventos_y_protocolos: [usize; 9],
    pub manejar_protocolo: unsafe extern "efiapi" fn(Manija, *const Guid, *mut *mut c_void) -> Estado,
    _intermedios: [usize; 9],
    pub salir_de_servicios: unsafe extern "efiapi" fn(Manija, usize) -> Estado,
    _contador: usize,
    pub esperar: unsafe extern "efiapi" fn(usize) -> Estado,
    pub perro_guardian: unsafe extern "efiapi" fn(usize, u64, usize, *const u16) -> Estado,
    _controladores: [usize; 2],
    pub abrir_protocolo:
        unsafe extern "efiapi" fn(Manija, *const Guid, *mut *mut c_void, Manija, Manija, u32) -> Estado,
    pub cerrar_protocolo: unsafe extern "efiapi" fn(Manija, *const Guid, Manija, Manija) -> Estado,
    _informacion: [usize; 2],
    pub localizar_manijas: unsafe extern "efiapi" fn(u32, *const Guid, *mut c_void, *mut usize, *mut *mut Manija) -> Estado,
    pub localizar_protocolo: unsafe extern "efiapi" fn(*const Guid, *mut c_void, *mut *mut c_void) -> Estado,
}

const _: () = {
    assert!(offset_of!(TablaSistema, servicios_ejecucion) == 88);
    assert!(offset_of!(TablaSistema, servicios_arranque) == 96);
    assert!(offset_of!(TablaSistema, cantidad_configuracion) == 104);
    assert!(offset_of!(TablaSistema, configuracion) == 112);
    assert!(offset_of!(TablaSistema, salida) == 64);
    assert!(offset_of!(ServiciosArranque, reservar_paginas) == 40);
    assert!(offset_of!(ServiciosArranque, obtener_mapa_memoria) == 56);
    assert!(offset_of!(ServiciosArranque, reservar_pool) == 64);
    assert!(offset_of!(ServiciosArranque, liberar_pool) == 72);
    assert!(offset_of!(ServiciosArranque, manejar_protocolo) == 152);
    assert!(offset_of!(ServiciosArranque, salir_de_servicios) == 232);
    assert!(offset_of!(ServiciosArranque, esperar) == 248);
    assert!(offset_of!(ServiciosArranque, perro_guardian) == 256);
    assert!(offset_of!(ServiciosArranque, abrir_protocolo) == 280);
    assert!(offset_of!(ServiciosArranque, localizar_manijas) == 312);
    assert!(offset_of!(ServiciosArranque, localizar_protocolo) == 320);
};

/// `LocateHandleBuffer` por protocolo.
pub const BUSCAR_POR_PROTOCOLO: u32 = 2;

/// Servicios de ejecución (hasta `GetVariable`, lo último que usa el cargador).
/// `SetVirtualAddressMap` se guarda como número: se comprueba que caiga en
/// código de servicios de ejecución antes de llamarla.
#[repr(C)]
pub struct ServiciosEjecucion {
    pub cabecera: CabeceraTabla,
    _hora: [usize; 4],
    pub fijar_mapa_virtual: usize,
    _convertir: usize,
    pub leer_variable: unsafe extern "efiapi" fn(*const u16, *const Guid, *mut u32, *mut usize, *mut c_void) -> Estado,
}

/// `ResetSystem(ResetType, ResetStatus, DataSize, ResetData)`: desplazamiento
/// en la tabla de servicios de ejecución.
pub const SERVICIOS_EJECUCION_REINICIAR: usize = 104;
pub type ReiniciarSistema = unsafe extern "efiapi" fn(u32, Estado, usize, *const c_void);

/// `SetVirtualAddressMap(MemoryMapSize, DescriptorSize, DescriptorVersion, VirtualMap)`.
pub type FijarMapaVirtual = unsafe extern "efiapi" fn(usize, usize, u32, *mut Descriptor) -> Estado;

const _: () = {
    assert!(offset_of!(ServiciosEjecucion, fijar_mapa_virtual) == 56);
    assert!(offset_of!(ServiciosEjecucion, leer_variable) == 72);
};

/// Cabecera de EFI_MEMORY_ATTRIBUTES_TABLE; le siguen `cantidad` descriptores
/// de `tam_descriptor` bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CabeceraAtributos {
    pub version: u32,
    pub cantidad: u32,
    pub tam_descriptor: u32,
    pub banderas: u32,
}

const _: () = {
    assert!(core::mem::size_of::<CabeceraAtributos>() == 16);
};

/// Aparato de bloques (EFI_BLOCK_IO_PROTOCOL).
#[repr(C)]
pub struct ProtocoloBloques {
    pub revision: u64,
    pub medio: *const MedioBloques,
    pub reiniciar: usize,
    pub leer: unsafe extern "efiapi" fn(*mut ProtocoloBloques, u32, u64, usize, *mut c_void) -> Estado,
    pub escribir: unsafe extern "efiapi" fn(*mut ProtocoloBloques, u32, u64, usize, *const c_void) -> Estado,
    pub vaciar: unsafe extern "efiapi" fn(*mut ProtocoloBloques) -> Estado,
}

/// EFI_BLOCK_IO_MEDIA (los campos de la revisión 1).
#[repr(C)]
pub struct MedioBloques {
    pub id: u32,
    pub removible: u8,
    pub presente: u8,
    pub particion_logica: u8,
    pub solo_lectura: u8,
    pub cache_escritura: u8,
    pub tamano_bloque: u32,
    pub alineacion: u32,
    pub ultimo_bloque: u64,
}

const _: () = {
    assert!(offset_of!(ProtocoloBloques, medio) == 8);
    assert!(offset_of!(ProtocoloBloques, leer) == 24);
    assert!(offset_of!(ProtocoloBloques, escribir) == 32);
    assert!(offset_of!(ProtocoloBloques, vaciar) == 40);
    assert!(offset_of!(MedioBloques, presente) == 5);
    assert!(offset_of!(MedioBloques, particion_logica) == 6);
    assert!(offset_of!(MedioBloques, tamano_bloque) == 12);
    assert!(offset_of!(MedioBloques, alineacion) == 16);
    assert!(offset_of!(MedioBloques, ultimo_bloque) == 24);
};

/// Imagen cargada (solo los campos que usa el cargador).
#[repr(C)]
pub struct ImagenCargada {
    pub revision: u32,
    pub padre: Manija,
    pub sistema: *mut TablaSistema,
    pub dispositivo: Manija,
}

#[repr(C)]
pub struct SistemaArchivosSimple {
    pub revision: u64,
    pub abrir_volumen: unsafe extern "efiapi" fn(*mut SistemaArchivosSimple, *mut *mut ProtocoloArchivo) -> Estado,
}

#[repr(C)]
pub struct ProtocoloArchivo {
    pub revision: u64,
    pub abrir: unsafe extern "efiapi" fn(
        *mut ProtocoloArchivo,
        *mut *mut ProtocoloArchivo,
        *const u16,
        u64,
        u64,
    ) -> Estado,
    pub cerrar: unsafe extern "efiapi" fn(*mut ProtocoloArchivo) -> Estado,
    pub borrar: usize,
    pub leer: unsafe extern "efiapi" fn(*mut ProtocoloArchivo, *mut usize, *mut c_void) -> Estado,
    pub escribir: usize,
    pub obtener_posicion: usize,
    pub fijar_posicion: usize,
    pub obtener_informacion:
        unsafe extern "efiapi" fn(*mut ProtocoloArchivo, *const Guid, *mut usize, *mut c_void) -> Estado,
}

const _: () = {
    assert!(offset_of!(ProtocoloArchivo, abrir) == 8);
    assert!(offset_of!(ProtocoloArchivo, cerrar) == 16);
    assert!(offset_of!(ProtocoloArchivo, leer) == 32);
    assert!(offset_of!(ProtocoloArchivo, obtener_informacion) == 64);
};

pub const ARCHIVO_MODO_LECTURA: u64 = 1;
pub const ARCHIVO_ATRIBUTO_DIRECTORIO: u64 = 0x10;

/// Información de un archivo (los campos fijos de `EFI_FILE_INFO`).
pub const INFO_ARCHIVO_TAMANO: usize = 8;
pub const INFO_ARCHIVO_ATRIBUTOS: usize = 72;
pub const INFO_ARCHIVO_NOMBRE: usize = 80;

#[repr(C)]
pub struct InfoModoGrafico {
    pub version: u32,
    pub horizontal: u32,
    pub vertical: u32,
    pub formato: u32,
    pub mascaras: [u32; 4],
    pub pixeles_por_linea: u32,
}

#[repr(C)]
pub struct ModoGrafico {
    pub maximo_modo: u32,
    pub modo: u32,
    pub info: *mut InfoModoGrafico,
    pub tamano_info: usize,
    pub base: u64,
    pub tamano: usize,
}

#[repr(C)]
pub struct ProtocoloGrafico {
    pub consultar_modo:
        unsafe extern "efiapi" fn(*mut ProtocoloGrafico, u32, *mut usize, *mut *mut InfoModoGrafico) -> Estado,
    pub fijar_modo: unsafe extern "efiapi" fn(*mut ProtocoloGrafico, u32) -> Estado,
    pub blt: usize,
    pub modo: *mut ModoGrafico,
}

const _: () = {
    assert!(offset_of!(ProtocoloGrafico, modo) == 24);
    assert!(offset_of!(ModoGrafico, base) == 24);
    assert!(offset_of!(InfoModoGrafico, pixeles_por_linea) == 32);
};

#[repr(C)]
pub struct ProtocoloRng {
    pub obtener_informacion: usize,
    pub obtener_numero: unsafe extern "efiapi" fn(*mut ProtocoloRng, usize, *const Guid, usize, *mut u8) -> Estado,
}

#[repr(C)]
pub struct ProtocoloTcg2 {
    pub capacidad: usize,
    pub registro_eventos: usize,
    pub extender_evento: unsafe extern "efiapi" fn(*mut ProtocoloTcg2, u64, u64, u64, *mut u8) -> Estado,
}

const _: () = {
    assert!(offset_of!(ProtocoloTcg2, extender_evento) == 16);
};

/// Descriptor del mapa de memoria (el tamaño real lo da `tam_descriptor`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Descriptor {
    pub tipo: u32,
    pub relleno: u32,
    pub fisica: u64,
    pub virtual_: u64,
    pub paginas: u64,
    pub atributos: u64,
}

const _: () = {
    assert!(offset_of!(Descriptor, fisica) == 8);
    assert!(offset_of!(Descriptor, virtual_) == 16);
    assert!(offset_of!(Descriptor, paginas) == 24);
    assert!(offset_of!(Descriptor, atributos) == 32);
    assert!(core::mem::size_of::<Descriptor>() == 40);
};

/// Mapa de memoria que devolvió `obtener_mapa`.
#[derive(Clone, Copy)]
pub struct InfoMapa {
    pub tamano: usize,
    pub llave: usize,
    pub tam_descriptor: usize,
    /// Versión de los descriptores (la que pide `SetVirtualAddressMap`).
    pub version: u32,
}

/// Servicios de arranque de UEFI. Vive solo hasta `salir_de_servicios`, que lo
/// consume: después ya no se puede llamar a nada del firmware.
pub struct Firmware {
    pub imagen: Manija,
    sistema: *mut TablaSistema,
    servicios: *mut ServiciosArranque,
}

impl Firmware {
    /// # Seguridad
    /// `imagen` y `sistema` son los argumentos que el firmware dio a `efi_main`.
    pub unsafe fn nuevo(imagen: Manija, sistema: *mut TablaSistema) -> Option<Firmware> {
        if sistema.is_null() {
            return None;
        }
        // SEGURIDAD: `sistema` no es nulo y lo entregó el firmware.
        let tabla = unsafe { &*sistema };
        if tabla.cabecera.firma != FIRMA_TABLA_SISTEMA || tabla.servicios_arranque.is_null() {
            return None;
        }
        Some(Firmware { imagen, sistema, servicios: tabla.servicios_arranque })
    }

    pub fn tabla_sistema(&self) -> *mut TablaSistema {
        self.sistema
    }

    fn servicios(&self) -> &ServiciosArranque {
        // SEGURIDAD: `servicios` lo entregó el firmware y sigue válido hasta
        // `salir_de_servicios`, que consume `self`.
        unsafe { &*self.servicios }
    }

    /// Si existe esa variable de UEFI y ocupa como mucho 8 bytes. `nombre` acaba en 0.
    pub fn hay_variable(&self, nombre: &[u16], guid: &Guid) -> bool {
        // SEGURIDAD: `sistema` lo entregó el firmware y se comprobó en `nuevo`.
        let ejecucion = unsafe { (*self.sistema).servicios_ejecucion };
        if ejecucion.is_null() || nombre.last() != Some(&0) {
            return false;
        }
        let mut datos = [0u8; 8];
        let mut largo = datos.len();
        // SEGURIDAD: la tabla no es nula y sigue válida hasta salir de los servicios de
        // arranque; el nombre acaba en 0 y `largo` dice lo que cabe en `datos`.
        let e = unsafe { ((*ejecucion).leer_variable)(nombre.as_ptr(), guid, core::ptr::null_mut(), &mut largo, datos.as_mut_ptr().cast()) };
        resultado(e).is_ok()
    }

    /// Desactiva el temporizador de vigilancia del firmware.
    pub fn desactivar_perro_guardian(&self) -> Result<(), Estado> {
        // SEGURIDAD: llamada al servicio con argumentos válidos (sin datos).
        let e = unsafe { (self.servicios().perro_guardian)(0, 0, 0, null()) };
        resultado(e)
    }

    /// Espera `microsegundos`.
    pub fn esperar(&self, microsegundos: usize) -> Result<(), Estado> {
        // SEGURIDAD: llamada al servicio con un número.
        let e = unsafe { (self.servicios().esperar)(microsegundos) };
        resultado(e)
    }

    /// Reserva páginas de 4 KiB. `direccion` solo cuenta para `RESERVA_HASTA`
    /// (máxima dirección, inclusive de la última página) y `RESERVA_EXACTA`.
    pub fn reservar_paginas(
        &self,
        tipo_reserva: u32,
        tipo_memoria: u32,
        paginas: usize,
        direccion: u64,
    ) -> Result<u64, Estado> {
        let mut obtenida = direccion;
        // SEGURIDAD: `obtenida` es una variable local válida para escritura.
        let e = unsafe { (self.servicios().reservar_paginas)(tipo_reserva, tipo_memoria, paginas, &mut obtenida) };
        resultado(e)?;
        Ok(obtenida)
    }

    pub fn liberar_paginas(&self, direccion: u64, paginas: usize) -> Result<(), Estado> {
        // SEGURIDAD: se llama con una región obtenida de `reservar_paginas`.
        let e = unsafe { (self.servicios().liberar_paginas)(direccion, paginas) };
        resultado(e)
    }

    /// Libera un bloque que reservó el propio firmware (por ejemplo, de `consultar_modo`).
    ///
    /// # Seguridad
    /// `bloque` debe venir de `reservar_pool` del firmware y no usarse después.
    pub unsafe fn liberar_pool(&self, bloque: *mut c_void) {
        // SEGURIDAD: lo garantiza quien llama.
        let _ = unsafe { (self.servicios().liberar_pool)(bloque) };
    }

    /// Primera instancia de un protocolo en cualquier manija.
    pub fn localizar_protocolo(&self, guid: &Guid) -> Result<*mut c_void, Estado> {
        let mut interfaz: *mut c_void = null_mut();
        // SEGURIDAD: `guid` e `interfaz` son referencias válidas durante la llamada.
        let e = unsafe { (self.servicios().localizar_protocolo)(guid, null_mut(), &mut interfaz) };
        resultado(e)?;
        if interfaz.is_null() { Err(NO_ENCONTRADO) } else { Ok(interfaz) }
    }

    /// Manijas que tienen el protocolo `guid`: (arreglo del firmware, cantidad).
    /// El arreglo se devuelve con `liberar_pool`.
    pub fn localizar_manijas(&self, guid: &Guid) -> Result<(*mut Manija, usize), Estado> {
        let mut cantidad = 0usize;
        let mut manijas: *mut Manija = null_mut();
        // SEGURIDAD: `guid`, `cantidad` y `manijas` son válidos durante la llamada.
        let e = unsafe { (self.servicios().localizar_manijas)(BUSCAR_POR_PROTOCOLO, guid, null_mut(), &mut cantidad, &mut manijas) };
        resultado(e)?;
        if manijas.is_null() { Err(NO_ENCONTRADO) } else { Ok((manijas, cantidad)) }
    }

    /// Interfaz de un protocolo en una manija concreta.
    pub fn manejar_protocolo(&self, manija: Manija, guid: &Guid) -> Result<*mut c_void, Estado> {
        let mut interfaz: *mut c_void = null_mut();
        // SEGURIDAD: `guid` e `interfaz` son referencias válidas durante la llamada.
        let e = unsafe { (self.servicios().manejar_protocolo)(manija, guid, &mut interfaz) };
        resultado(e)?;
        if interfaz.is_null() { Err(NO_ENCONTRADO) } else { Ok(interfaz) }
    }

    /// Pide el mapa de memoria. Si `buffer` es corto devuelve `Err((BUFFER_CORTO, bytes_necesarios))`.
    ///
    /// # Seguridad
    /// `buffer` debe tener `capacidad` bytes válidos para escritura, alineados a 8.
    pub unsafe fn obtener_mapa(&self, buffer: *mut u8, capacidad: usize) -> Result<InfoMapa, (Estado, usize)> {
        let mut tamano = capacidad;
        let mut llave = 0usize;
        let mut tam_descriptor = 0usize;
        let mut version = 0u32;
        // SEGURIDAD: las variables locales son válidas y `buffer` lo garantiza quien llama.
        let e = unsafe {
            (self.servicios().obtener_mapa_memoria)(&mut tamano, buffer, &mut llave, &mut tam_descriptor, &mut version)
        };
        if e != EXITO {
            return Err((e, tamano));
        }
        Ok(InfoMapa { tamano, llave, tam_descriptor, version })
    }

    /// Sale de los servicios de arranque. Consume el firmware: después no se
    /// puede llamar a nada de UEFI.
    pub fn salir_de_servicios(self, llave: usize) -> Result<(), (Firmware, Estado)> {
        // SEGURIDAD: llamada con la manija de la imagen y la llave del último mapa.
        let e = unsafe { (self.servicios().salir_de_servicios)(self.imagen, llave) };
        if e == EXITO { Ok(()) } else { Err((self, e)) }
    }
}

pub fn resultado(estado: Estado) -> Result<(), Estado> {
    if estado == EXITO { Ok(()) } else { Err(estado) }
}

/// Convierte texto ASCII en UTF-16 terminado en 0, al compilar.
pub const fn a_utf16<const N: usize>(texto: &str) -> [u16; N] {
    let bytes = texto.as_bytes();
    let mut salida = [0u16; N];
    let mut i = 0;
    while i < bytes.len() && i + 1 < N {
        salida[i] = bytes[i] as u16;
        i += 1;
    }
    salida
}

/// Texto literal ASCII como `&'static [u16]` terminado en 0.
macro_rules! utf16 {
    ($texto:expr) => {{
        const TEXTO: &str = $texto;
        const CODIFICADO: [u16; TEXTO.len() + 1] = $crate::uefi::a_utf16::<{ TEXTO.len() + 1 }>(TEXTO);
        &CODIFICADO
    }};
}
