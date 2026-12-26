//! Registros y estructuras de EHCI 1.0.

/// De capacidad, desde el principio del BAR 0.
pub const HCIVERSION: usize = 0x02;
pub const HCSPARAMS: usize = 0x04;
pub const HCCPARAMS: usize = 0x08;

/// Operacionales, desde `CAPLENGTH`.
pub const USBCMD: usize = 0x00;
pub const USBSTS: usize = 0x04;
pub const USBINTR: usize = 0x08;
pub const FRINDEX: usize = 0x0c;
pub const CTRLDSSEGMENT: usize = 0x10;
pub const PERIODICLISTBASE: usize = 0x14;
pub const ASYNCLISTADDR: usize = 0x18;
pub const CONFIGFLAG: usize = 0x40;
pub const PORTSC: usize = 0x44;
/// El modo de los controladores con traductor propio (ChipIdea/TDI).
pub const USBMODE: usize = 0x68;

pub mod cmd {
    pub const CORRER: u32 = 1 << 0;
    pub const REINICIAR: u32 = 1 << 1;
    pub const PERIODICO: u32 = 1 << 4;
    pub const ASINCRONO: u32 = 1 << 5;
    /// Timbre: avisar cuando suelte lo quitado del horario asíncrono.
    pub const IAAD: u32 = 1 << 6;
    /// Interrumpir como mucho cada microtrama.
    pub const UMBRAL_1: u32 = 1 << 16;
}

pub mod sts {
    pub const INTERRUPCION: u32 = 1 << 0;
    pub const ERROR: u32 = 1 << 1;
    pub const PUERTO: u32 = 1 << 2;
    pub const FALLO_SISTEMA: u32 = 1 << 4;
    pub const IAA: u32 = 1 << 5;
    pub const DETENIDO: u32 = 1 << 12;
    pub const PERIODICO: u32 = 1 << 14;
    pub const ASINCRONO: u32 = 1 << 15;
    pub const A_BORRAR: u32 = 0x3f;
}

pub mod puerto {
    pub const CONECTADO: u32 = 1 << 0;
    pub const CAMBIO_CONEXION: u32 = 1 << 1;
    pub const HABILITADO: u32 = 1 << 2;
    pub const CAMBIO_HABILITADO: u32 = 1 << 3;
    pub const SOBRECORRIENTE: u32 = 1 << 4;
    pub const CAMBIO_SOBRECORRIENTE: u32 = 1 << 5;
    pub const REANUDAR: u32 = 1 << 6;
    pub const SUSPENDIDO: u32 = 1 << 7;
    pub const REINICIO: u32 = 1 << 8;
    /// Estado de las líneas; `K` es un aparato de baja velocidad.
    pub const LINEAS: u32 = 3 << 10;
    pub const LINEAS_K: u32 = 1 << 10;
    pub const ENERGIA: u32 = 1 << 12;
    pub const COMPANERO: u32 = 1 << 13;
    pub const PRUEBA_DESDE: u32 = 16;
    pub const DESPERTAR: u32 = 7 << 20;
    /// Se borran escribiendo 1: nunca se devuelven al escribir.
    pub const RWC: u32 = CAMBIO_CONEXION | CAMBIO_HABILITADO | CAMBIO_SOBRECORRIENTE;
}

/// Tipo de un enlace del horario (bits 2:1) y su bit de final.
pub mod enlace {
    pub const FIN: u32 = 1;
    pub const ITD: u32 = 0 << 1;
    pub const QH: u32 = 1 << 1;
    pub const SITD: u32 = 2 << 1;
}

/// Token de un qTD (y de la ventana del QH).
pub mod token {
    pub const PING: u32 = 1 << 0;
    pub const FALTO_MICROTRAMA: u32 = 1 << 2;
    pub const ERROR_TRANSACCION: u32 = 1 << 3;
    pub const DESBORDE: u32 = 1 << 4;
    pub const ERROR_BUFER: u32 = 1 << 5;
    pub const DETENIDO: u32 = 1 << 6;
    pub const ACTIVO: u32 = 1 << 7;
    pub const PID_SALE: u32 = 0 << 8;
    pub const PID_ENTRA: u32 = 1 << 8;
    pub const PID_SETUP: u32 = 2 << 8;
    pub const TRES_ERRORES: u32 = 3 << 10;
    pub const IOC: u32 = 1 << 15;
    pub const LARGO_DESDE: u32 = 16;
    pub const DATA1: u32 = 1 << 31;
}

/// Palabras de un QH.
pub mod qh {
    pub const HORIZONTAL: usize = 0;
    pub const CARACTERISTICAS: usize = 1;
    pub const CAPACIDADES: usize = 2;
    pub const ACTUAL: usize = 3;
    pub const SIGUIENTE: usize = 4;
    pub const ALTERNATIVO: usize = 5;
    pub const TOKEN: usize = 6;
    pub const PAGINAS: usize = 7;

    pub const CONTROL_DE_TOGGLE: u32 = 1 << 14;
    pub const CABEZA: u32 = 1 << 15;
    pub const CONTROL_LENTO: u32 = 1 << 27;
}

/// Estado de las transacciones de un iTD y de un siTD.
pub mod iso {
    pub const ITD_ACTIVO: u32 = 1 << 31;
    pub const ITD_ERROR_BUFER: u32 = 1 << 30;
    pub const ITD_DESBORDE: u32 = 1 << 29;
    pub const ITD_ERROR_TRANSACCION: u32 = 1 << 28;
    pub const ITD_IOC: u32 = 1 << 15;
    pub const SITD_ACTIVO: u32 = 1 << 7;
    pub const SITD_ERR: u32 = 1 << 6;
    pub const SITD_ERROR_BUFER: u32 = 1 << 5;
    pub const SITD_DESBORDE: u32 = 1 << 4;
    pub const SITD_ERROR_TRANSACCION: u32 = 1 << 3;
    pub const SITD_FALTO_MICROTRAMA: u32 = 1 << 2;
    pub const SITD_IOC: u32 = 1 << 31;
}
