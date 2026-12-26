//! Registros de UHCI 1.1 (en puertos de E/S) y sus descriptores.

use core::arch::asm;

pub const USBCMD: u16 = 0x00;
pub const USBSTS: u16 = 0x02;
pub const USBINTR: u16 = 0x04;
pub const FRNUM: u16 = 0x06;
pub const FRBASEADD: u16 = 0x08;
pub const PORTSC: u16 = 0x10;

pub mod cmd {
    pub const CORRER: u16 = 1 << 0;
    pub const REINICIAR: u16 = 1 << 1;
    pub const SUSPENSION_GLOBAL: u16 = 1 << 3;
    pub const REANUDACION_GLOBAL: u16 = 1 << 4;
    pub const CONFIGURADO: u16 = 1 << 6;
    /// Paquetes de 64 bytes al recuperar ancho de banda.
    pub const PAQUETE_64: u16 = 1 << 7;
}

pub mod sts {
    pub const INTERRUPCION: u16 = 1 << 0;
    pub const ERROR: u16 = 1 << 1;
    pub const REANUDACION: u16 = 1 << 2;
    pub const FALLO_SISTEMA: u16 = 1 << 3;
    pub const FALLO_PROCESO: u16 = 1 << 4;
    pub const DETENIDO: u16 = 1 << 5;
    pub const A_BORRAR: u16 = 0x1f;
}

/// Plazo o CRC, reanudación, fin de transferencia y paquete corto.
pub const INTERRUPCIONES: u16 = 0x0f;
pub const INTERRUPCION_REANUDAR: u16 = 1 << 1;

pub mod puerto {
    pub const CONECTADO: u16 = 1 << 0;
    pub const CAMBIO_CONEXION: u16 = 1 << 1;
    pub const HABILITADO: u16 = 1 << 2;
    pub const CAMBIO_HABILITADO: u16 = 1 << 3;
    pub const REANUDACION: u16 = 1 << 6;
    /// Se lee siempre en 1: así se cuentan los puertos.
    pub const SIEMPRE_UNO: u16 = 1 << 7;
    pub const BAJA: u16 = 1 << 8;
    pub const REINICIO: u16 = 1 << 9;
    pub const SOBRECORRIENTE: u16 = 1 << 10;
    pub const CAMBIO_SOBRECORRIENTE: u16 = 1 << 11;
    pub const SUSPENDIDO: u16 = 1 << 12;
    /// Se borran escribiendo 1.
    pub const RWC: u16 = CAMBIO_CONEXION | CAMBIO_HABILITADO | CAMBIO_SOBRECORRIENTE;
}

/// Enlaces de la lista de tramas, los QH y los TD.
pub mod enlace {
    pub const FIN: u32 = 1;
    pub const QH: u32 = 1 << 1;
    /// Seguir con el siguiente TD sin pasar a otra cola.
    pub const EN_PROFUNDIDAD: u32 = 1 << 2;
    pub const DIRECCION: u32 = !0xf;
}

/// Palabras de un TD.
pub mod td {
    pub const ENLACE: usize = 0;
    pub const ESTADO: usize = 1;
    pub const PEDIDO: usize = 2;
    pub const BUFER: usize = 3;

    pub const ERROR_BITS: u32 = 1 << 17;
    pub const ERROR_CRC: u32 = 1 << 18;
    pub const DESBORDE: u32 = 1 << 20;
    pub const ERROR_BUFER: u32 = 1 << 21;
    pub const DETENIDO: u32 = 1 << 22;
    pub const ACTIVO: u32 = 1 << 23;
    pub const IOC: u32 = 1 << 24;
    pub const ISOCRONO: u32 = 1 << 25;
    pub const LENTO: u32 = 1 << 26;
    pub const TRES_ERRORES: u32 = 3 << 27;
    pub const ERRORES_DESDE: u32 = 27;
    /// Un paquete corto detiene la cola.
    pub const CORTO: u32 = 1 << 29;
    pub const CUALQUIER_ERROR: u32 = ERROR_BITS | ERROR_CRC | DESBORDE | ERROR_BUFER | DETENIDO;

    pub const PID_SETUP: u32 = 0x2d;
    pub const PID_ENTRA: u32 = 0x69;
    pub const PID_SALE: u32 = 0xe1;
    pub const TOGGLE: u32 = 1 << 19;

    /// El largo de un paquete va menos uno; `0x7ff` es ninguno.
    pub fn pedir(bytes: usize) -> u32 {
        (bytes.wrapping_sub(1) as u32 & 0x7ff) << 21
    }

    pub fn movidos(estado: u32) -> u32 {
        estado.wrapping_add(1) & 0x7ff
    }
}

/// Los registros en el espacio de puertos, desde la base del BAR 4.
#[derive(Clone, Copy)]
pub struct Puertos {
    pub base: u16,
}

impl Puertos {
    pub fn leer16(&self, r: u16) -> u16 {
        let v: u16;
        // SEGURIDAD: el núcleo habilitó a este proceso los puertos del BAR, que
        // son los únicos que se tocan.
        unsafe { asm!("in ax, dx", out("ax") v, in("dx") self.base.wrapping_add(r), options(nostack, preserves_flags)) };
        v
    }

    pub fn escribir16(&self, r: u16, v: u16) {
        // SEGURIDAD: igual que al leer.
        unsafe { asm!("out dx, ax", in("dx") self.base.wrapping_add(r), in("ax") v, options(nostack, preserves_flags)) };
    }

    pub fn leer32(&self, r: u16) -> u32 {
        let v: u32;
        // SEGURIDAD: igual que en `leer16`.
        unsafe { asm!("in eax, dx", out("eax") v, in("dx") self.base.wrapping_add(r), options(nostack, preserves_flags)) };
        v
    }

    pub fn escribir32(&self, r: u16, v: u32) {
        // SEGURIDAD: igual que en `leer16`.
        unsafe { asm!("out dx, eax", in("dx") self.base.wrapping_add(r), in("eax") v, options(nostack, preserves_flags)) };
    }
}
