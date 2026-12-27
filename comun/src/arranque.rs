//! Información que el cargador entrega al núcleo.
//!
//! Todo es `repr(C)` y de tamaño fijo para que el cargador (objetivo UEFI) y el
//! núcleo (objetivo sin sistema) lo lean igual. Las direcciones marcadas como
//! físicas se leen a través del mapa directo; las virtuales ya son válidas en
//! las tablas de páginas que deja el cargador.

/// Firma de `InfoArranque`: "NUVAROK\0" en little endian.
pub const FIRMA_INFO: u64 = u64::from_le_bytes(*b"NUVAROK\0");
/// Versión del formato de `InfoArranque`. Cambia con cualquier cambio de campos.
pub const VERSION_INFO: u32 = 3;

/// Tamaño de página base.
pub const PAGINA: u64 = 4096;

/// Máximo de regiones del mapa de memoria que se entregan.
pub const MAX_REGIONES: usize = 512;
/// Máximo de programas del paquete de arranque.
pub const MAX_PROGRAMAS: usize = 120;
/// Largo máximo del nombre de un programa del paquete de arranque.
pub const LARGO_NOMBRE: usize = 48;
/// Largo máximo de la línea de opciones del núcleo.
pub const LARGO_OPCIONES: usize = 256;

/// Información completa del arranque. El cargador la deja en memoria de tipo
/// `TipoRegion::DatosArranque`, que el núcleo libera cuando ya no la necesita.
#[repr(C)]
pub struct InfoArranque {
    pub firma: u64,
    pub version: u32,
    pub _relleno: u32,

    /// Base virtual del mapa directo de toda la memoria física (aleatoria).
    pub mapa_directo: u64,
    /// Base virtual donde quedó la imagen del núcleo (aleatoria).
    pub nucleo_virtual: u64,
    /// Dirección física donde está copiada la imagen del núcleo.
    pub nucleo_fisica: u64,
    /// Tamaño en bytes de la imagen cargada del núcleo (de `__imagen_inicio` a `__imagen_fin`).
    pub nucleo_tamano: u64,
    /// Archivo ELF completo del núcleo, tal como estaba en la memoria USB,
    /// para leer su tabla de símbolos al mostrar fallos.
    pub nucleo_elf_fisica: u64,
    pub nucleo_elf_tamano: u64,

    /// Pila inicial de la CPU de arranque (virtual, dentro del mapa directo).
    pub pila_inicial: u64,
    pub pila_inicial_tamano: u64,

    /// Raíz de las tablas de páginas que deja el cargador (física).
    pub tablas_paginas: u64,

    /// Página física bajo 1 MiB reservada para el trampolín de arranque de
    /// las demás CPU y para despertar de la suspensión.
    pub trampolin_fisica: u64,

    /// Pantalla entregada por el firmware (GOP).
    pub pantalla: Pantalla,
    /// Dirección virtual donde el cargador mapeó el framebuffer con combinación
    /// de escrituras (`disposicion::PANTALLA_TEMPRANA`).
    pub pantalla_virtual: u64,
    /// Estado de la consola de texto del cargador, para que el núcleo siga
    /// escribiendo justo debajo sin borrar lo que ya se mostró.
    pub consola: EstadoConsola,

    /// Dirección física del RSDP de ACPI (versión 2 o posterior), 0 si no hay.
    pub rsdp: u64,
    /// Dirección física de la tabla SMBIOS 3 (punto de entrada), 0 si no hay.
    pub smbios: u64,
    /// Dirección virtual (en `disposicion::ZONA_EFI_INICIO..ZONA_EFI_FIN`) de
    /// la tabla del sistema EFI después de `SetVirtualAddressMap`, para los
    /// servicios de ejecución; 0 si el cargador no los dejó listos.
    pub tabla_sistema_efi: u64,

    /// Marca del TSC tomada por el cargador al empezar, para medir el arranque.
    pub tsc_inicio_cargador: u64,
    /// Marca del TSC justo antes de saltar al núcleo.
    pub tsc_salto_nucleo: u64,

    /// Semilla aleatoria reunida por el cargador (RDSEED/RDRAND, protocolo RNG
    /// de UEFI y variación del TSC).
    pub semilla: [u8; 32],

    /// Región persistente entre arranques (física, 0 si no se reservó): el
    /// primer MiB es el registro del núcleo; desde el MiB 1 hasta
    /// `registro_previo_tamano`, el volcado del último fallo del núcleo
    /// (`comun::volcado`). El cargador intenta 16 MiB y, si no caben, 1 MiB
    /// (sin volcado).
    pub registro_previo: u64,
    pub registro_previo_tamano: u64,

    /// Línea de opciones del núcleo (texto UTF-8 terminado en 0), leída de
    /// `\NUVAROK\OPCIONES.TXT` si existe.
    pub opciones: [u8; LARGO_OPCIONES],

    /// GUID único (los 16 bytes de la tabla GPT) de la partición de la que el
    /// firmware cargó el cargador; en cero si el firmware no lo dice.
    pub particion: [u8; 16],

    pub cantidad_regiones: u32,
    pub cantidad_programas: u32,
    pub regiones: [RegionMemoria; MAX_REGIONES],
    pub programas: [Programa; MAX_PROGRAMAS],
}

/// Formato de los píxeles del framebuffer.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatoPixel {
    /// Byte 0 = rojo, 1 = verde, 2 = azul, 3 = reservado.
    RojoVerdeAzul = 0,
    /// Byte 0 = azul, 1 = verde, 2 = rojo, 3 = reservado.
    AzulVerdeRojo = 1,
    /// Máscaras arbitrarias, descritas en `mascaras`.
    Mascaras = 2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Pantalla {
    /// Dirección física del framebuffer lineal.
    pub fisica: u64,
    /// Tamaño total del framebuffer en bytes.
    pub tamano: u64,
    pub ancho: u32,
    pub alto: u32,
    /// Píxeles por línea (puede ser mayor que `ancho`).
    pub pixeles_por_linea: u32,
    pub formato: FormatoPixel,
    /// Máscaras rojo, verde, azul y reservado si `formato == Mascaras`.
    pub mascaras: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadoConsola {
    pub fila: u32,
    pub columna: u32,
}

/// Tipo de una región física, ya traducido del mapa de UEFI.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoRegion {
    /// Memoria libre para el núcleo.
    Libre = 0,
    /// Memoria que usaron el cargador y los servicios de arranque: queda libre
    /// en cuanto el núcleo deja de leer `InfoArranque` y lo que apunta.
    Recuperable = 1,
    /// Datos del arranque que el núcleo debe leer antes de liberar
    /// (esta estructura, ELF del núcleo, programas, tablas iniciales).
    DatosArranque = 2,
    /// Imagen cargada del núcleo. Nunca se libera.
    Nucleo = 3,
    /// Tablas ACPI que se pueden recuperar después de leerlas.
    AcpiRecuperable = 4,
    /// Memoria ACPI NVS: no se toca nunca.
    AcpiNvs = 5,
    /// Código y datos de los servicios de ejecución UEFI: no se tocan.
    ServiciosEjecucion = 6,
    /// Registros de aparatos mapeados en memoria.
    Mmio = 7,
    /// Memoria defectuosa reportada por el firmware.
    Defectuosa = 8,
    /// Memoria persistente.
    Persistente = 9,
    /// Cualquier otra cosa reservada.
    Reservada = 10,
    /// Pantalla (framebuffer) del firmware.
    Pantalla = 11,
    /// Registro persistente entre arranques: nunca se entrega como libre.
    RegistroPersistente = 12,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RegionMemoria {
    pub inicio: u64,
    pub paginas: u64,
    pub tipo: TipoRegion,
    /// Atributos UEFI originales (EFI_MEMORY_UC, WC, WB, RUNTIME...).
    pub atributos_efi: u32,
    /// Dirección virtual en la zona EFI que el cargador dio a la región si
    /// tiene EFI_MEMORY_RUNTIME y `SetVirtualAddressMap` la aceptó (0 si no).
    pub virtual_efi: u64,
}

impl RegionMemoria {
    pub const VACIA: RegionMemoria = RegionMemoria {
        inicio: 0,
        paginas: 0,
        tipo: TipoRegion::Reservada,
        atributos_efi: 0,
        virtual_efi: 0,
    };

    pub const fn fin(&self) -> u64 {
        self.inicio + self.paginas * PAGINA
    }
}

/// Un archivo del paquete de arranque (programas de `\NUVAROK\PROGRAMAS`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Programa {
    /// Nombre del archivo en minúsculas, UTF-8, terminado en 0.
    pub nombre: [u8; LARGO_NOMBRE],
    pub fisica: u64,
    pub tamano: u64,
}

impl Programa {
    pub const VACIO: Programa = Programa {
        nombre: [0; LARGO_NOMBRE],
        fisica: 0,
        tamano: 0,
    };

    pub fn nombre(&self) -> &str {
        let largo = self.nombre.iter().position(|&b| b == 0).unwrap_or(LARGO_NOMBRE);
        core::str::from_utf8(&self.nombre[..largo]).unwrap_or("?")
    }
}

/// Disposición de la tabla PAT (MSR 0x277) que programa el cargador y que el
/// núcleo conserva en todas las CPU. Índice = PAT<<2 | PCD<<1 | PWT.
pub mod pat {
    /// Valor del MSR: 0=WB, 1=WC, 2=UC-, 3=UC, 4=WB, 5=WT, 6=UC-, 7=UC.
    pub const VALOR_MSR: u64 = 0x0007_0406_0007_0106;
    /// Normal (WB): PWT=0, PCD=0, PAT=0.
    pub const INDICE_NORMAL: u8 = 0;
    /// Combinación de escrituras (WC): PWT=1.
    pub const INDICE_COMBINAR: u8 = 1;
    /// Sin caché (UC): PWT=1, PCD=1.
    pub const INDICE_SIN_CACHE: u8 = 3;
    /// Escritura directa (WT): PAT=1, PWT=1.
    pub const INDICE_ESCRITURA_DIRECTA: u8 = 5;
}

/// Disposición del espacio virtual que comparten cargador y núcleo.
pub mod disposicion {
    /// Inicio de la mitad alta (primera dirección canónica del núcleo).
    pub const MITAD_ALTA: u64 = 0xffff_8000_0000_0000;
    /// El mapa directo empieza en `MAPA_DIRECTO_MIN + k GiB`, con k aleatorio.
    pub const MAPA_DIRECTO_MIN: u64 = 0xffff_8000_0000_0000;
    /// Cantidad de posiciones (de 1 GiB) posibles para la base del mapa directo.
    /// El mapa directo puede ocupar hasta 64 TiB a partir de su base.
    pub const MAPA_DIRECTO_POSICIONES: u64 = 16 * 1024;
    /// Tamaño máximo del mapa directo.
    pub const MAPA_DIRECTO_MAX: u64 = 64 << 40;
    /// Zona virtual del núcleo (pilas con guarda, MMIO del núcleo, mapeos temporales).
    pub const ZONA_NUCLEO_INICIO: u64 = 0xffff_c000_0000_0000;
    pub const ZONA_NUCLEO_FIN: u64 = 0xffff_d000_0000_0000;
    /// Framebuffer del firmware mapeado por el cargador con caché WC (índice PAT 1).
    pub const PANTALLA_TEMPRANA: u64 = 0xffff_d000_0000_0000;
    /// Ventana de los servicios de ejecución UEFI: el cargador mapea ahí cada
    /// región con EFI_MEMORY_RUNTIME, a `ZONA_EFI_INICIO + (física − base)`.
    pub const ZONA_EFI_INICIO: u64 = 0xffff_e000_0000_0000;
    pub const ZONA_EFI_FIN: u64 = 0xffff_e100_0000_0000;
    /// La imagen del núcleo se coloca en `IMAGEN_MIN + k * 2 MiB`.
    pub const IMAGEN_MIN: u64 = 0xffff_ffff_8000_0000;
    /// Posiciones posibles de la imagen (de 2 MiB) dentro del último GiB y medio.
    pub const IMAGEN_POSICIONES: u64 = 640;
    /// Espacio de usuario: de `USUARIO_INICIO` a `USUARIO_FIN` (exclusivo).
    pub const USUARIO_INICIO: u64 = 0x0000_0000_0001_0000;
    pub const USUARIO_FIN: u64 = 0x0000_8000_0000_0000;
    /// En un espacio con zona huésped, la zona huésped ocupa la mitad baja del
    /// espacio de usuario y la anfitriona la mitad alta.
    pub const HUESPED_FIN: u64 = 0x0000_4000_0000_0000;
}
