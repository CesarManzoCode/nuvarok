//! Registros y descriptores de OHCI 1.0a.

pub const REVISION: usize = 0x00;
pub const CONTROL: usize = 0x04;
pub const ORDEN: usize = 0x08;
pub const ESTADO: usize = 0x0c;
pub const HABILITAR: usize = 0x10;
pub const DESHABILITAR: usize = 0x14;
pub const HCCA: usize = 0x18;
pub const CABEZA_CONTROL: usize = 0x20;
pub const ACTUAL_CONTROL: usize = 0x24;
pub const CABEZA_BULK: usize = 0x28;
pub const ACTUAL_BULK: usize = 0x2c;
pub const INTERVALO_TRAMA: usize = 0x34;
pub const NUMERO_TRAMA: usize = 0x3c;
pub const INICIO_PERIODICO: usize = 0x40;
pub const UMBRAL_LENTO: usize = 0x44;
pub const RAIZ_A: usize = 0x48;
pub const RAIZ_B: usize = 0x4c;
pub const RAIZ_ESTADO: usize = 0x50;
pub const PUERTO: usize = 0x54;

/// `HcControl`.
pub mod control {
    /// Cuatro transacciones de control por cada una de bulk.
    pub const PROPORCION: u32 = 3;
    pub const PERIODICA: u32 = 1 << 2;
    pub const ISOCRONAS: u32 = 1 << 3;
    pub const CONTROL: u32 = 1 << 4;
    pub const BULK: u32 = 1 << 5;
    pub const ESTADO: u32 = 3 << 6;
    pub const REINICIO: u32 = 0 << 6;
    pub const REANUDAR: u32 = 1 << 6;
    pub const OPERATIVO: u32 = 2 << 6;
    pub const SUSPENDIDO: u32 = 3 << 6;
    /// Lo maneja el firmware por interrupciones de gestión.
    pub const DEL_FIRMWARE: u32 = 1 << 8;
    pub const DESPERTAR_CONECTADO: u32 = 1 << 9;
    pub const DESPERTAR: u32 = 1 << 10;
}

/// `HcCommandStatus`.
pub mod orden {
    pub const REINICIAR: u32 = 1 << 0;
    pub const HAY_CONTROL: u32 = 1 << 1;
    pub const HAY_BULK: u32 = 1 << 2;
    pub const PEDIR_CONTROL: u32 = 1 << 3;
}

pub mod interrupcion {
    pub const HECHOS: u32 = 1 << 1;
    pub const REANUDACION: u32 = 1 << 3;
    pub const IRRECUPERABLE: u32 = 1 << 4;
    pub const PUERTOS: u32 = 1 << 6;
    pub const CAMBIO_DE_DUENO: u32 = 1 << 30;
    pub const TODAS: u32 = 1 << 31;
}

/// `HcRhPortStatus`: se lee un estado y escribir un 1 es una orden.
pub mod puerto {
    pub const CONECTADO: u32 = 1 << 0;
    pub const HABILITADO: u32 = 1 << 1;
    pub const SUSPENDIDO: u32 = 1 << 2;
    pub const SOBRECORRIENTE: u32 = 1 << 3;
    pub const REINICIO: u32 = 1 << 4;
    pub const ENERGIA: u32 = 1 << 8;
    pub const BAJA: u32 = 1 << 9;
    pub const CAMBIO_CONEXION: u32 = 1 << 16;
    pub const CAMBIO_HABILITADO: u32 = 1 << 17;
    pub const CAMBIO_SUSPENSION: u32 = 1 << 18;
    pub const CAMBIO_SOBRECORRIENTE: u32 = 1 << 19;
    pub const CAMBIO_REINICIO: u32 = 1 << 20;

    pub const ORDEN_DESHABILITAR: u32 = 1 << 0;
    pub const ORDEN_SUSPENDER: u32 = 1 << 2;
    pub const ORDEN_REANUDAR: u32 = 1 << 3;
    pub const ORDEN_REINICIAR: u32 = 1 << 4;
    pub const ORDEN_ENCENDER: u32 = 1 << 8;
    pub const ORDEN_APAGAR: u32 = 1 << 9;
}

/// El ED (4.2) y sus palabras.
pub mod ed {
    pub const CARACTERISTICAS: usize = 0;
    pub const FINAL: usize = 1;
    pub const PRIMERO: usize = 2;
    pub const SIGUIENTE: usize = 3;

    pub const SALE: u32 = 1 << 11;
    pub const ENTRA: u32 = 2 << 11;
    pub const LENTO: u32 = 1 << 13;
    pub const SALTAR: u32 = 1 << 14;
    pub const ISOCRONO: u32 = 1 << 15;

    pub const DETENIDO: u32 = 1 << 0;
    pub const TOGGLE: u32 = 1 << 1;
}

/// El TD general (4.3.1).
pub mod td {
    /// Un paquete corto no es un error.
    pub const REDONDEO: u32 = 1 << 18;
    pub const PID_SETUP: u32 = 0 << 19;
    pub const PID_SALE: u32 = 1 << 19;
    pub const PID_ENTRA: u32 = 2 << 19;
    pub const INTERRUPCION_DESDE: u32 = 21;
    pub const SIN_INTERRUPCION: u32 = 7;
    /// El toggle lo pone el TD: `DATA0` y `DATA1`.
    pub const DATA0: u32 = 2 << 24;
    pub const DATA1: u32 = 3 << 24;
    pub const TOGGLE_PROPIO: u32 = 1 << 25;
    /// Código de «todavía sin tocar».
    pub const SIN_TOCAR: u32 = 0xf << 28;
}

/// Códigos de terminación (4.3.3).
pub mod codigo {
    pub const BIEN: u32 = 0;
    pub const RECHAZO: u32 = 4;
    pub const DESBORDE: u32 = 8;
    pub const FALTARON: u32 = 9;
    pub const BUFER_LLENO: u32 = 12;
    pub const BUFER_VACIO: u32 = 13;
    pub const SIN_TOCAR: u32 = 14;
}
