//! Registros, órdenes y bloques de la interfaz PQI y de su modo de arranque
//! (SIS). Todo está en el primer BAR de memoria.

pub mod sis {
    pub const TIMBRE_AL_CHIP: usize = 0x20;
    pub const MASCARA: usize = 0x34;
    pub const TIMBRE_AL_HOST: usize = 0x9c;
    pub const LIMPIAR_TIMBRE_AL_HOST: usize = 0xa0;
    /// Memoria de un registro para quien conduce: dice en qué modo quedó.
    pub const APUNTE: usize = 0xb0;
    pub const ESTADO: usize = 0xbc;
    pub const BUZON: usize = 0x1000;

    pub const APUNTE_EN_PQI: u32 = 0x1;

    pub const ARRIBA: u32 = 0x80;
    pub const PANICO: u32 = 0x100;

    pub const VOLVER_A_SIS: u32 = 0x1;
    pub const USAR_MSIX: u32 = 0x40;
    pub const USAR_LINEA: u32 = 0x80;
    pub const REINICIO_SUAVE: u32 = 0x100;
    pub const ORDEN_LISTA: u32 = 0x200;
    pub const AQUIETAR_REINICIO: u32 = 0x0100_0000;
    /// En el timbre al host.
    pub const ORDEN_HECHA: u32 = 0x1000;

    pub const PROPIEDADES: u32 = 0x19;
    pub const ESTRUCTURA_BASE: u32 = 0x1b;
    pub const CAPACIDADES_PQI: u32 = 0x3000;
    pub const BIEN: u32 = 0x1;
    pub const PROPIEDADES_EXTENDIDAS: u32 = 0x0080_0000;
    pub const PIDE_SMARTARRAY: u32 = 0x2;
    pub const PIDE_PQI: u32 = 0x4;
    pub const SABE_AQUIETAR: u32 = 0x8;

    pub const REVISION_BASE: u32 = 9;
    pub const BYTES_BASE: usize = 24;
}

/// Registros PQI, desde `BASE`.
pub mod pqi {
    pub const BASE: usize = 0x4000;
    pub const BYTES: usize = 0x100;

    pub const FIRMA: usize = 0;
    pub const FUNCION: usize = 8;
    pub const PLAZO_REINICIO: usize = 20;
    pub const LINEA_DESTAPAR: usize = 32;
    pub const ESTADO_APARATO: usize = 64;
    pub const ADMIN_IQ_PI: usize = 72;
    pub const ADMIN_OQ_CI: usize = 80;
    pub const ADMIN_IQ: usize = 88;
    pub const ADMIN_OQ: usize = 96;
    pub const ADMIN_IQ_CI: usize = 104;
    pub const ADMIN_OQ_PI: usize = 112;
    pub const ADMIN_CUANTOS: usize = 120;
    pub const REINICIO: usize = 144;

    pub const FIRMA_PQI: [u8; 8] = *b"PQI DREG";
    pub const CREAR_ADMIN: u32 = 1;
    pub const LIBRE: u8 = 0;
    pub const TODO_LISTO: u32 = 2;

    // Registro de reinicio: tipo en los bits 0..3, acción en los bits 5..8.
    pub const REINICIO_DURO: u32 = 3;
    pub const ACCION_REINICIAR: u32 = 1 << 5;
    pub const ACCION_MASCARA: u32 = 7 << 5;
    pub const ACCION_HECHA: u32 = 2 << 5;
}

/// Las unidades de información que van y vienen por las colas.
pub mod iu {
    pub const TMF: u8 = 0x13;
    pub const RAID: u8 = 0x14;
    pub const ADMINISTRACION: u8 = 0x60;
    pub const PEDIR_SUCESOS: u8 = 0x72;
    pub const FIJAR_SUCESOS: u8 = 0x73;
    pub const RECONOCER_SUCESO: u8 = 0xf6;

    pub const R_GESTION: u8 = 0x81;
    pub const R_TMF: u8 = 0x93;
    pub const R_ADMINISTRACION: u8 = 0xe0;
    pub const R_BIEN: u8 = 0xf0;
    pub const R_ERROR: u8 = 0xf2;

    pub const ELEMENTO_ADMIN: usize = 64;
    pub const ELEMENTO_IQ: usize = 128;
    pub const ELEMENTO_OQ: usize = 16;
    pub const ELEMENTO_SUCESO: usize = 32;
    pub const COLA_ADMIN_IQ: usize = 8;
    pub const COLA_ADMIN_OQ: usize = 20;
    pub const COLA_SUCESOS: usize = 32;
    /// Largo declarado de una orden de administración (sin la cabecera).
    pub const LARGO_ADMIN: u16 = 0x3c;

    pub const CREAR_IQ: u8 = 0x10;
    pub const CREAR_OQ: u8 = 0x11;
    pub const INFORMAR_CAPACIDAD: u8 = 0;

    pub const DE_DATOS_NINGUNA: u8 = 0;
    pub const AL_APARATO: u8 = 1;
    pub const DEL_APARATO: u8 = 2;
    /// La lista de tramos sigue fuera de la unidad de información.
    pub const PARCIAL: u8 = 1 << 2;

    pub const TRAMO_ULTIMO: u32 = 0x4000_0000;
    pub const TRAMO_CADENA: u32 = 0x8000_0000;

    pub const REINICIAR_LUN: u8 = 0x8;
    pub const TMF_HECHA: u8 = 0;
    pub const TMF_LOGRADA: u8 = 8;

    /// Tipos de suceso que se piden: enchufe, hardware, discos, volúmenes y
    /// los dos del camino directo.
    pub const SUCESOS: [u8; 6] = [0x1, 0x2, 0x4, 0x5, 0xfd, 0xfe];
}

/// El bloque de error de una orden fallida.
pub mod error {
    pub const BYTES: usize = 276;
    pub const RESULTADO_SALIDA: usize = 1;
    pub const ESTADO_SCSI: usize = 5;
    pub const LARGO_SENTIDO: usize = 8;
    pub const LARGO_RESPUESTA: usize = 10;
    pub const TRANSFERIDO: usize = 16;
    pub const DATOS: usize = 20;

    pub const BIEN: u8 = 0x0;
    pub const DE_MENOS: u8 = 0x1;
    pub const DE_MAS: u8 = 0x41;
    pub const PROTOCOLO: u8 = 0xf1;
    pub const HARDWARE: u8 = 0xf2;
    pub const ABORTADA_SIN_PEDIRLO: u8 = 0xf3;
    pub const ABORTADA: u8 = 0xf4;
    pub const PLAZO: u8 = 0xf5;
}

/// Órdenes propias del firmware, dentro de un CDB.
pub mod ciss {
    pub const INFORMAR_LOGICAS: u8 = 0xc2;
    pub const INFORMAR_FISICAS: u8 = 0xc3;
    pub const FISICAS_FORMATO_2: u8 = 2;
    pub const LOGICAS_CON_IDENTIFICADOR: u8 = 1;
    pub const BMIC_LEER: u8 = 0x26;
    pub const BMIC_ESCRIBIR: u8 = 0x27;
    pub const IDENTIFICAR_CONTROLADOR: u8 = 0x11;
    pub const VACIAR_CACHE: u8 = 0xc2;
}
