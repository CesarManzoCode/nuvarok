//! Los registros de la interfaz de anfitrión (NHI) en su BAR 0: los de la
//! especificación USB4 y los que solo tienen los chips de Intel.

/// Base de los anillos de envío: 16 bytes por anillo.
pub const ENVIO: usize = 0x0_0000;
pub const RECEPCION: usize = 0x0_8000;
/// Desde la base de cada anillo.
pub const INDICES: usize = 8;
pub const MEDIDA: usize = 12;

/// Opciones de cada anillo: 32 bytes por anillo.
pub const OPCIONES_ENVIO: usize = 0x1_9800;
pub const OPCIONES_RECEPCION: usize = 0x2_9800;
pub const OPCION_MARCAS: usize = 4;

pub const FLUJO: u32 = 1 << 28;
pub const CRUDO: u32 = 1 << 30;
pub const ENCENDIDO: u32 = 1 << 31;
pub const FLUJO_DESDE: u32 = 12;
pub const FLUJO_MASCARA: u32 = 0x7FF << FLUJO_DESDE;

/// Qué anillo avisó: un bit por anillo de envío, después los de recepción y
/// después los de recepción desbordados.
pub const AVISARON: usize = 0x3_7800;
pub const LIMPIAR_AVISOS: usize = 0x3_7808;
/// Interrupciones habilitadas: envío y después recepción.
pub const HABILITADAS: usize = 0x3_8200;
pub const DESHABILITAR: usize = 0x3_8208;
/// Tiempo mínimo entre interrupciones de cada vector, en unidades de 256 ns.
pub const RITMO: usize = 0x3_8C00;
/// A qué vector va cada anillo: 4 bits por anillo.
pub const VECTOR: usize = 0x3_8C40;

pub const CAPACIDADES: usize = 0x3_9640;
/// Versión de la interfaz desde la que es USB4 v2.
pub const VERSION_2: u32 = 0x40;

pub const VARIOS: usize = 0x3_9864;
/// Intel: leer los avisos los limpia solo para el vector que disparó.
pub const LIMPIEZA_SOLA_INTEL: u32 = 1 << 2;
/// Los demás: leer los avisos no los limpia.
pub const SIN_LIMPIEZA_SOLA: u32 = 1 << 17;

pub const REINICIO: usize = 0x3_9898;
pub const REINICIAR_ANFITRION: u32 = 1;

// El buzón del firmware de Intel.
pub const CORREO_DATO: usize = 0x3_9900;
pub const CORREO_ORDEN: usize = 0x3_9904;
pub const CORREO_ERROR: u32 = 1 << 30;
pub const CORREO_PEDIR: u32 = 1 << 31;
pub const CORREO_SALIDA: usize = 0x3_990C;
pub const FIRMWARE: usize = 0x3_9944;
pub const FIRMWARE_CORRE: u32 = 1;
pub const FIRMWARE_COMPROBADO: u32 = 1 << 31;

/// Lo que tiene que medir el BAR para que quepan todos.
pub const LARGO: usize = 0x3_9948;

/// Configuración PCI de los integrados de Intel (desde Ice Lake).
pub mod integrado {
    pub const LISTO: u32 = 0xC8;
    pub const LISTO_BIT: u32 = 1 << 31;
    pub const IDENTIFICADOR_BAJO: u32 = 0xCC;
    pub const IDENTIFICADOR_ALTO: u32 = 0xD0;
    pub const LATENCIA: u32 = 0xE0;
    pub const LATENCIA_MAXIMA: u32 = 0xE4;
    pub const ENLACE_HECHO: u32 = 0xEC;
    pub const ENLACE_ORDEN: u32 = 0xF0;
    pub const ENLACE_VALIDA: u32 = 1;
    pub const ENERGIA: u32 = 0xFC;
    pub const FORZAR_ENERGIA: u32 = 1 << 1;
    pub const ESPERA_DMA: u32 = 0xFF << 24;
    pub const ESPERA_DMA_VALOR: u32 = 0x22 << 24;

    /// Órdenes al controlador de enlace.
    pub const A_DORMIR: u32 = 0x02;
    pub const A_DORMIR_SIN_DESPERTAR: u32 = 0x03;
    pub const PREPARAR_REINICIO: u32 = 0x21;
}
