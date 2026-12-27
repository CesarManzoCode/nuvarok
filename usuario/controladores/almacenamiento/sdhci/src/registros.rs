//! Los registros de un controlador SDHCI (especificación «SD Host Controller»,
//! versiones 1.00 a 4.20).

pub const SDMA: usize = 0x00;
pub const BLOQUE: usize = 0x04;
pub const CUENTA: usize = 0x06;
pub const ARGUMENTO: usize = 0x08;
pub const TRANSFERENCIA: usize = 0x0C;
pub const ORDEN: usize = 0x0E;
pub const RESPUESTA: usize = 0x10;
pub const DATOS: usize = 0x20;
pub const ESTADO: usize = 0x24;
pub const CONTROL: usize = 0x28;
pub const ALIMENTACION: usize = 0x29;
pub const RELOJ: usize = 0x2C;
pub const PLAZO: usize = 0x2E;
pub const REINICIO: usize = 0x2F;
pub const AVISOS: usize = 0x30;
pub const AVISOS_ACTIVOS: usize = 0x34;
pub const AVISOS_SENAL: usize = 0x38;
pub const ERROR_AUTOMATICO: usize = 0x3C;
pub const CONTROL2: usize = 0x3E;
pub const CAPACIDADES: usize = 0x40;
pub const CAPACIDADES1: usize = 0x44;
pub const CORRIENTE: usize = 0x48;
pub const ERROR_ADMA: usize = 0x54;
pub const ADMA: usize = 0x58;
pub const ADMA_ALTA: usize = 0x5C;
pub const VERSION: usize = 0xFE;
/// Lo mínimo que mide la ventana de una ranura.
pub const VENTANA: usize = 0x100;

pub mod transferencia {
    pub const DMA: u16 = 0x01;
    pub const CONTAR_BLOQUES: u16 = 0x02;
    pub const CMD12_AUTOMATICA: u16 = 0x04;
    pub const LEER: u16 = 0x10;
    pub const VARIOS: u16 = 0x20;
}

pub mod orden {
    pub const RESPUESTA_LARGA: u16 = 0x01;
    pub const RESPUESTA_CORTA: u16 = 0x02;
    pub const RESPUESTA_CON_ESPERA: u16 = 0x03;
    pub const CRC: u16 = 0x08;
    pub const INDICE: u16 = 0x10;
    pub const DATOS: u16 = 0x20;
    pub const ABORTAR: u16 = 0xC0;
}

pub mod estado {
    pub const ORDEN_OCUPADA: u32 = 0x1;
    pub const DATOS_OCUPADOS: u32 = 0x2;
    pub const PUEDE_ESCRIBIR: u32 = 0x400;
    pub const PUEDE_LEER: u32 = 0x800;
    pub const TARJETA: u32 = 0x1_0000;
    pub const DETECCION_NIVEL: u32 = 0x4_0000;
    /// En 1, la escritura está permitida (el seguro no está puesto).
    pub const SIN_SEGURO: u32 = 0x8_0000;
    pub const DAT0: u32 = 0x10_0000;
}

pub mod control {
    pub const LUZ: u8 = 0x01;
    pub const CUATRO: u8 = 0x02;
    pub const ALTA: u8 = 0x04;
    pub const DMA_MASCARA: u8 = 0x18;
    pub const ADMA32: u8 = 0x10;
    pub const ADMA64: u8 = 0x18;
    pub const OCHO: u8 = 0x20;
}

pub mod alimentacion {
    pub const ENCENDIDA: u8 = 0x01;
    pub const V180: u8 = 0x0A;
    pub const V300: u8 = 0x0C;
    pub const V330: u8 = 0x0E;
}

pub mod reloj {
    pub const INTERNO: u16 = 0x0001;
    pub const ESTABLE: u16 = 0x0002;
    pub const TARJETA: u16 = 0x0004;
    pub const PLL: u16 = 0x0008;
    pub const PROGRAMABLE: u16 = 0x0020;
}

pub mod reinicio {
    pub const TODO: u8 = 0x01;
    pub const ORDEN: u8 = 0x02;
    pub const DATOS: u8 = 0x04;
}

pub mod aviso {
    pub const RESPUESTA: u32 = 0x1;
    pub const FIN_DATOS: u32 = 0x2;
    pub const FIN_DMA: u32 = 0x8;
    pub const LUGAR_PARA_ESCRIBIR: u32 = 0x10;
    pub const DATOS_PARA_LEER: u32 = 0x20;
    pub const INSERCION: u32 = 0x40;
    pub const RETIRO: u32 = 0x80;
    pub const TARJETA: u32 = 0x100;
    pub const CQE: u32 = 0x4000;
    pub const ERROR: u32 = 0x8000;
    pub const PLAZO_ORDEN: u32 = 0x1_0000;
    pub const CRC_ORDEN: u32 = 0x2_0000;
    pub const FIN_ORDEN: u32 = 0x4_0000;
    pub const INDICE: u32 = 0x8_0000;
    pub const PLAZO_DATOS: u32 = 0x10_0000;
    pub const CRC_DATOS: u32 = 0x20_0000;
    pub const FIN_DATOS_MAL: u32 = 0x40_0000;
    pub const AUTOMATICA: u32 = 0x100_0000;
    pub const ADMA: u32 = 0x200_0000;
    pub const AFINACION: u32 = 0x400_0000;
    pub const ERRORES: u32 = 0xFFFF_8000;
}

pub mod control2 {
    pub const MODO_MASCARA: u16 = 0x0007;
    pub const SDR12: u16 = 0;
    pub const SDR25: u16 = 1;
    pub const SDR50: u16 = 2;
    pub const SDR104: u16 = 3;
    pub const DDR50: u16 = 4;
    /// No es de la norma; lo usan los controladores con HS400.
    pub const HS400: u16 = 5;
    pub const SENAL_180: u16 = 0x0008;
    pub const FUERZA_MASCARA: u16 = 0x0030;
    pub const AFINAR: u16 = 0x0040;
    pub const AFINADO: u16 = 0x0080;
    pub const VERSION4: u16 = 0x1000;
    pub const DIRECCIONES_64: u16 = 0x2000;
    pub const PREFIJADOS: u16 = 0x8000;
}

pub mod cap {
    pub const PLAZO_EN_MHZ: u32 = 0x80;
    pub const OCHO: u32 = 0x4_0000;
    pub const ADMA2: u32 = 0x8_0000;
    pub const ALTA: u32 = 0x20_0000;
    pub const SDMA: u32 = 0x40_0000;
    pub const V330: u32 = 0x100_0000;
    pub const V300: u32 = 0x200_0000;
    pub const V180: u32 = 0x400_0000;
    pub const BITS64_V4: u32 = 0x800_0000;
    pub const BITS64: u32 = 0x1000_0000;
    // En CAPACIDADES1.
    pub const SDR50: u32 = 0x1;
    pub const SDR104: u32 = 0x2;
    pub const DDR50: u32 = 0x4;
    pub const AFINAR_SDR50: u32 = 0x2000;
    /// No es de la norma (bit 63): HS400 en algunos controladores.
    pub const HS400: u32 = 0x8000_0000;
}

/// Atributos de un descriptor ADMA2.
pub mod adma {
    pub const VALIDO_TRANSFERIR: u16 = 0x21;
    pub const FIN: u16 = 0x2;
}
