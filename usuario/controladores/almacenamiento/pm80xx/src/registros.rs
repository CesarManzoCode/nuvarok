//! Registros, códigos y la tabla de tarjetas. Hay dos generaciones: SPC (8001),
//! con mensajes de 64 bytes, y SPCv (8006 en adelante), de 128.

/// Registros del espacio de mensajes, en el BAR 0.
pub mod msgu {
    pub const TIMBRE_AL_CHIP: usize = 0x00; // SPCv
    pub const TIMBRE_AL_CHIP_SPC: usize = 0x04;
    pub const SCRATCH_0: usize = 0x44;
    pub const SCRATCH_1: usize = 0x48;
    pub const SCRATCH_2: usize = 0x4c;
    pub const SCRATCH_3: usize = 0x50;
    pub const HOST_SCRATCH_0: usize = 0x54;
    /// Reinicio suave de SPCv.
    pub const REINICIO_SUAVE: usize = 0x1000;

    // SPCv
    pub const ODCR: usize = 0x28;
    pub const ODMR: usize = 0x30;
    pub const ODMR_U: usize = 0x34;
    pub const ODMR_CLR: usize = 0x38;
    // SPC
    pub const ODCR_SPC: usize = 0x40;
    pub const ODMR_SPC: usize = 0x74;

    /// Lo que se escribe en el timbre: tomar la tabla, soltarla.
    pub const TABLA_TOMAR: u32 = 0x01;
    pub const TABLA_SOLTAR: u32 = 0x02;
}

/// Desplazamientos de la tabla principal.
pub mod tabla {
    pub const REVISION_FIRMWARE: usize = 0x08;
    pub const MAXIMO_ORDENES: usize = 0x0c;
    pub const MAXIMO_SGL: usize = 0x10;
    pub const ESTADO_GENERAL: usize = 0x18;
    pub const COLAS_ENTRADA: usize = 0x1c;
    pub const COLAS_SALIDA: usize = 0x20;
    pub const CRC_SUCESOS: usize = 0x48;
    pub const REGISTRO_SUCESOS: usize = 0x50;
    pub const REGISTRO_PCS: usize = 0x60;
    pub const AVISO_FATAL: usize = 0x70;
    pub const LUCES: usize = 0x84;
    pub const RECUPERAR_PUERTO: usize = 0x94;

    pub const ESTADO_MPI_MASCARA: u32 = 0x07;
    pub const MPI_SIN_INICIAR: u32 = 0;
    pub const MPI_INICIADO: u32 = 1;
}

/// Códigos de las órdenes (cola de entrada).
pub mod orden {
    pub const ARRANCAR_PHY: u32 = 4;
    pub const SSP_ES: u32 = 6;
    pub const SSP_TAREA: u32 = 7;
    pub const SSP_ABORTAR: u32 = 15;
    pub const BORRAR_APARATO: u32 = 16;
    pub const SMP: u32 = 18;
    pub const SMP_ABORTAR: u32 = 20;
    pub const SATA: u32 = 23;
    pub const SATA_ABORTAR: u32 = 24;
    pub const CONTROL_PHY: u32 = 25;
    pub const LEER_NVMD: u32 = 40;
    pub const ESTADO_APARATO: u32 = 42;
    pub const REGISTRAR_SPC: u32 = 22;
    pub const REGISTRAR_SPCV: u32 = 50;
    pub const ATENDIDO_SPC: u32 = 37;
    pub const ATENDIDO_SPCV: u32 = 51;
}

/// Códigos de lo que vuelve (cola de salida).
pub mod vuelve {
    pub const SUCESO_SPC: u32 = 4;
    pub const SUCESO_SPCV: u32 = 0x700;
    pub const SSP: u32 = 5;
    pub const SMP: u32 = 6;
    pub const CONTROL_PHY: u32 = 7;
    pub const REGISTRADO_SPC: u32 = 10;
    pub const REGISTRADO_SPCV: u32 = 0x832;
    pub const BORRADO: u32 = 11;
    pub const SATA: u32 = 13;
    pub const SUCESO_SATA: u32 = 14;
    pub const SUCESO_SSP: u32 = 15;
    pub const SSP_ABORTADA: u32 = 26;
    pub const SATA_ABORTADA: u32 = 27;
    pub const SALTAR: u32 = 33;
    pub const SMP_ABORTADA: u32 = 34;
    pub const NVMD: u32 = 35;
    pub const APARATO_LLEGA: u32 = 0x720;
    pub const PHY_ARRANCADO: u32 = 0x804;
    pub const PHY_PARADO: u32 = 0x805;
}

/// Sucesos del hardware.
pub mod suceso {
    pub const SAS_ARRIBA: u32 = 0x04;
    pub const SATA_ARRIBA: u32 = 0x05;
    pub const SATA_ESPERA_GIRO: u32 = 0x06;
    pub const PHY_ABAJO: u32 = 0x07;
    pub const PUERTO_INVALIDO: u32 = 0x08;
    pub const CAMBIO_DIFUNDIDO: u32 = 0x09;

    pub const PUERTO_EN_PERDIDA: u32 = 0x02;
    pub const PUERTO_SIN_VALIDEZ: u32 = 0x08;
}

/// Operaciones de `CONTROL_PHY`.
pub mod phy {
    pub const REINICIO_FUERTE: u32 = 0x02;
    pub const AVISAR_GIRO: u32 = 0x10;
}

/// Estados con que terminan las órdenes.
pub mod io {
    pub const BIEN: u32 = 0x00;
    pub const ABORTADA: u32 = 0x01;
    pub const SOBRAN: u32 = 0x02;
    pub const FALTAN: u32 = 0x03;
    pub const SIN_APARATO: u32 = 0x07;
    pub const CORTE: u32 = 0x0e;
    pub const PHY_NO_LISTO: u32 = 0x0f;
    pub const APERTURA_PRIMERA: u32 = 0x10;
    pub const APERTURA_ULTIMA: u32 = 0x18;
    pub const NCQ_ABORTADAS: u32 = 0x23;
    pub const APERTURA_REINTENTOS: u32 = 0x24;
    pub const PUERTO_REINICIANDO: u32 = 0x38;
    pub const APARATO_INOPERATIVO: u32 = 0x39;
    pub const APARATO_RECUPERANDO: u32 = 0x3a;
    pub const APARATO_EN_ERROR: u32 = 0x3e;
}

/// Lo que cambia de una tarjeta a otra.
#[derive(Clone, Copy)]
pub struct Tarjeta {
    pub fabricante: u16,
    pub aparato: u16,
    pub spc: bool,
    pub phys: u8,
    /// Los de 8 puertos con un solo procesador de entradas y salidas.
    pub un_iop: bool,
}

impl Tarjeta {
    pub fn de(fabricante: u16, aparato: u16, subsistema: u16) -> Tarjeta {
        let grande = matches!(subsistema, 0x0016 | 0x1600);
        let spc = matches!(aparato, 0x8001 | 0x0042 | 0x8081);
        let phys = match aparato {
            0x8006 | 0x8018 | 0x8019 | 0x8076 | 0x8077 | 0x8072 => 16,
            0x8088 | 0x8089 if grande => 16,
            _ => 8,
        };
        let un_iop = matches!(aparato, 0x8008 | 0x8009) || matches!(aparato, 0x8088 | 0x8089) && !grande;
        Tarjeta { fabricante, aparato, spc, phys, un_iop }
    }
}
