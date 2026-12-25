//! Registros, bits y formatos de xHCI (especificación xHCI 1.2: capítulos 5
//! y 6). Solo constantes y funciones puras.

// --- Registros de capacidad (desde la base del BAR) ---------------------------------------

pub const CAP_LONGITUD: usize = 0x00;
pub const CAP_VERSION: usize = 0x02;
pub const CAP_HCS1: usize = 0x04;
pub const CAP_HCS2: usize = 0x08;
pub const CAP_HCC1: usize = 0x10;
pub const CAP_DBOFF: usize = 0x14;
pub const CAP_RTSOFF: usize = 0x18;
pub const CAP_HCC2: usize = 0x1c;

/// `HCCPARAMS1`.
pub mod hcc1 {
    /// Direcciones de 64 bits.
    pub const AC64: u32 = 1 << 0;
    /// Contextos de 64 bytes.
    pub const CSZ: u32 = 1 << 2;
    /// Los puertos tienen control de energía.
    pub const PPC: u32 = 1 << 3;
    /// Exponente (menos uno) de la mayor tabla de corrientes.
    pub const CORRIENTES_DESPLAZAMIENTO: u32 = 12;
    pub const XECP_DESPLAZAMIENTO: u32 = 16;
}

/// `HCCPARAMS2`.
pub mod hcc2 {
    /// Con este bit, el `Mult` del contexto de un punto va en cero.
    pub const LEC: u32 = 1 << 4;
}

/// Bits de la capacidad «Supported Protocol» de USB 2.
pub mod protocolo2 {
    /// El chip pasa solo a L1.
    pub const HLC: u32 = 1 << 19;
}

// --- Registros operativos (desde la base + `CAP_LONGITUD`) --------------------------------

pub const OP_CMD: usize = 0x00;
pub const OP_STS: usize = 0x04;
pub const OP_PAGINA: usize = 0x08;
pub const OP_DNCTRL: usize = 0x14;
pub const OP_CRCR: usize = 0x18;
pub const OP_DCBAAP: usize = 0x30;
pub const OP_CONFIG: usize = 0x38;
pub const OP_PUERTOS: usize = 0x400;
/// Tamaño del bloque de registros de cada puerto.
pub const PUERTO_TAMANO: usize = 0x10;
/// Desde el `PORTSC` de cada puerto.
pub const PUERTO_PMSC: usize = 0x04;
pub const PUERTO_HLPMC: usize = 0x0c;
/// Aviso `FUNCTION_WAKE` en `DNCTRL`.
pub const DNCTRL_DESPERTAR: u32 = 1 << 1;

/// `USBCMD`.
pub mod cmd {
    pub const EJECUTAR: u32 = 1 << 0;
    pub const REINICIO: u32 = 1 << 1;
    pub const INTE: u32 = 1 << 2;
    pub const HSEE: u32 = 1 << 3;
}

/// `USBSTS`.
pub mod sts {
    pub const DETENIDO: u32 = 1 << 0;
    pub const ERROR_SISTEMA: u32 = 1 << 2;
    pub const EINT: u32 = 1 << 3;
    pub const CAMBIO_PUERTO: u32 = 1 << 4;
    pub const NO_LISTO: u32 = 1 << 11;
    pub const ERROR_CONTROLADOR: u32 = 1 << 12;
}

/// `CRCR`.
pub mod crcr {
    pub const CICLO: u64 = 1 << 0;
    pub const PARAR: u64 = 1 << 1;
    pub const ABORTAR: u64 = 1 << 2;
    pub const CORRIENDO: u64 = 1 << 3;
}

// --- Registros de ejecución (desde `RTSOFF`) -----------------------------------------------

/// Cuenta de microtramas (14 bits), desde la base de ejecución.
pub const MFINDEX: usize = 0x00;
pub const VUELTA_MFINDEX: u32 = 1 << 14;

/// Registros del interruptor `n`, desde la base de ejecución.
pub const fn interruptor(n: usize) -> usize {
    0x20 + 0x20 * n
}
pub const INT_IMAN: usize = 0x00;
pub const INT_IMOD: usize = 0x04;
pub const INT_ERSTSZ: usize = 0x08;
pub const INT_ERSTBA: usize = 0x10;
pub const INT_ERDP: usize = 0x18;

/// `IMAN`.
pub mod iman {
    /// Interrupción pendiente (se borra escribiendo 1).
    pub const PENDIENTE: u32 = 1 << 0;
    pub const HABILITADA: u32 = 1 << 1;
}

/// Bit de «manejador de eventos ocupado» de `ERDP`.
pub const ERDP_EHB: u64 = 1 << 3;

// --- Puertos ------------------------------------------------------------------------------

/// `PORTSC`.
pub mod portsc {
    /// Aparato conectado.
    pub const CONECTADO: u32 = 1 << 0;
    /// Puerto habilitado (escribir 1 lo deshabilita: nunca se escribe).
    pub const HABILITADO: u32 = 1 << 1;
    pub const SOBRECORRIENTE: u32 = 1 << 3;
    pub const REINICIO: u32 = 1 << 4;
    pub const ENLACE_SHIFT: u32 = 5;
    pub const ENLACE_MASCARA: u32 = 0xf << 5;
    pub const ENERGIA: u32 = 1 << 9;
    pub const VELOCIDAD_SHIFT: u32 = 10;
    pub const VELOCIDAD_MASCARA: u32 = 0xf << 10;
    /// Escribir el estado del enlace.
    pub const ESCRIBIR_ENLACE: u32 = 1 << 16;
    pub const CAMBIO_CONEXION: u32 = 1 << 17;
    pub const CAMBIO_HABILITADO: u32 = 1 << 18;
    pub const CAMBIO_REINICIO_CALIENTE: u32 = 1 << 19;
    pub const CAMBIO_SOBRECORRIENTE: u32 = 1 << 20;
    pub const CAMBIO_REINICIO: u32 = 1 << 21;
    pub const CAMBIO_ENLACE: u32 = 1 << 22;
    pub const CAMBIO_CONFIGURACION: u32 = 1 << 23;
    /// El aparato no se puede quitar.
    pub const NO_REMOVIBLE: u32 = 1 << 30;
    /// Reinicio en caliente (solo USB 3).
    pub const REINICIO_CALIENTE: u32 = 1 << 31;
    /// Todos los bits de cambio (se borran escribiendo 1).
    pub const CAMBIOS: u32 = CAMBIO_CONEXION
        | CAMBIO_HABILITADO
        | CAMBIO_REINICIO_CALIENTE
        | CAMBIO_SOBRECORRIENTE
        | CAMBIO_REINICIO
        | CAMBIO_ENLACE
        | CAMBIO_CONFIGURACION;
    /// Lo que se conserva al escribir el registro sin querer cambiar nada:
    /// los bits de solo lectura (conectado, sobrecorriente, velocidad, no
    /// removible) y los que se guardan (energía, indicador, despertares). El
    /// estado del enlace se ignora salvo con `ESCRIBIR_ENLACE`.
    pub const NEUTRO: u32 = CONECTADO
        | SOBRECORRIENTE
        | VELOCIDAD_MASCARA
        | NO_REMOVIBLE
        | ENERGIA
        | (0x3 << 14)
        | (0x7 << 25);

    /// Estados del enlace (`PLS`).
    pub const ENLACE_U0: u32 = 0;
    pub const ENLACE_U1: u32 = 1;
    pub const ENLACE_U2: u32 = 2;
    pub const ENLACE_U3: u32 = 3;
    pub const ENLACE_DESHABILITADO: u32 = 4;
    pub const ENLACE_RX_DETECT: u32 = 5;
    pub const ENLACE_INACTIVO: u32 = 6;
    pub const ENLACE_SONDEO: u32 = 7;
    pub const ENLACE_RECUPERACION: u32 = 8;
    pub const ENLACE_REINICIO: u32 = 9;
    pub const ENLACE_CUMPLIMIENTO: u32 = 10;
    pub const ENLACE_REANUDANDO: u32 = 15;
}

/// `PORTPMSC` y `PORTHLPMC` de un puerto USB 2.
pub mod pmsc2 {
    pub const DESPERTAR: u32 = 1 << 3;
    pub const BESL_SHIFT: u32 = 4;
    pub const RANURA_SHIFT: u32 = 8;
    /// El chip pasa solo a L1 (`HLE`).
    pub const AUTOMATICO: u32 = 1 << 16;
    /// `PORTHLPMC`: espera hasta L1, en unidades de 256 µs.
    pub const ESPERA_L1_SHIFT: u32 = 2;
    pub const BESLD_SHIFT: u32 = 10;
}

/// Nombre del estado del enlace de un puerto.
pub fn nombre_enlace(pls: u32) -> &'static str {
    match pls {
        0 => "U0",
        1 => "U1",
        2 => "U2",
        3 => "U3",
        4 => "deshabilitado",
        5 => "RxDetect",
        6 => "inactivo",
        7 => "sondeo",
        8 => "recuperación",
        9 => "reinicio en caliente",
        10 => "cumplimiento",
        11 => "prueba",
        15 => "reanudación",
        _ => "?",
    }
}

// --- TRB ---------------------------------------------------------------------------------

/// Tipos de TRB (bits 10..15 del control).
pub mod trb {
    pub const NORMAL: u32 = 1;
    pub const CONFIGURACION: u32 = 2;
    pub const DATOS: u32 = 3;
    pub const ESTADO: u32 = 4;
    pub const ISOCRONO: u32 = 5;
    pub const ENLACE: u32 = 6;
    pub const NADA: u32 = 8;
    pub const HABILITAR_RANURA: u32 = 9;
    pub const DESHABILITAR_RANURA: u32 = 10;
    pub const DIRECCIONAR: u32 = 11;
    pub const CONFIGURAR_ENDPOINT: u32 = 12;
    pub const EVALUAR: u32 = 13;
    pub const REINICIAR_ENDPOINT: u32 = 14;
    pub const DETENER_ENDPOINT: u32 = 15;
    pub const FIJAR_DEQUE: u32 = 16;
    pub const REINICIAR_APARATO: u32 = 17;
    pub const ANCHO_DE_PUERTO: u32 = 21;
    pub const COMANDO_NADA: u32 = 23;
    pub const EVENTO_TRANSFERENCIA: u32 = 32;
    pub const EVENTO_COMANDO: u32 = 33;
    pub const EVENTO_PUERTO: u32 = 34;
    pub const EVENTO_ANCHO_BANDA: u32 = 35;
    pub const EVENTO_ANFITRION: u32 = 37;
    pub const EVENTO_NOTIFICACION: u32 = 38;
    pub const EVENTO_INDICE_MARCO: u32 = 39;

    pub const CICLO: u32 = 1 << 0;
    /// En un enlace: alternar el ciclo.
    pub const ALTERNAR: u32 = 1 << 1;
    /// En una transferencia: interrumpir en paquete corto.
    pub const ISP: u32 = 1 << 2;
    pub const ENCADENAR: u32 = 1 << 4;
    /// Interrumpir al terminar (evento de transferencia).
    pub const IOC: u32 = 1 << 5;
    /// Datos inmediatos en el parámetro (etapa de configuración).
    pub const IDT: u32 = 1 << 6;
    /// No interrumpir por el evento de este TRB.
    pub const BEI: u32 = 1 << 9;
    /// Isócrono: en el primer intervalo que se pueda.
    pub const SIA: u32 = 1 << 31;
    pub const TRAMA_SHIFT: u32 = 20;
    /// Isócrono: ráfagas del paquete menos una, y paquetes de la última menos uno.
    pub const RAFAGAS_SHIFT: u32 = 7;
    pub const ULTIMA_RAFAGA_SHIFT: u32 = 16;
    /// En una transferencia, lo que queda detrás de este TRB (dentro de `estado`).
    pub const QUEDA_SHIFT: u32 = 17;
    /// En una transferencia, a qué interruptor va su evento (dentro de `estado`).
    pub const INTERRUPTOR_SHIFT: u32 = 22;
    /// Dirección de entrada (etapas de datos y de estado).
    pub const ENTRADA: u32 = 1 << 16;
    /// En órdenes de direccionar: no mandar `SET_ADDRESS`.
    pub const BSR: u32 = 1 << 9;
    /// En «detener endpoint»: suspender.
    pub const SUSPENDER: u32 = 1 << 23;

    pub const fn tipo(tipo: u32) -> u32 {
        tipo << 10
    }
}

/// Códigos de finalización.
pub mod codigo {
    pub const EXITO: u8 = 1;
    pub const ERROR_BUFER: u8 = 2;
    pub const BABBLE: u8 = 3;
    pub const ERROR_TRANSACCION: u8 = 4;
    pub const ERROR_TRB: u8 = 5;
    pub const STALL: u8 = 6;
    pub const SIN_RECURSOS: u8 = 7;
    pub const ANCHO_BANDA: u8 = 8;
    pub const SIN_RANURAS: u8 = 9;
    pub const RANURA_NO_HABILITADA: u8 = 11;
    pub const ENDPOINT_NO_HABILITADO: u8 = 12;
    pub const PAQUETE_CORTO: u8 = 13;
    pub const ANILLO_VACIO: u8 = 14;
    pub const ANILLO_SIN_LUGAR: u8 = 15;
    pub const ERROR_PARAMETRO: u8 = 17;
    pub const ERROR_ESTADO_CONTEXTO: u8 = 19;
    pub const SERVICIO_PERDIDO: u8 = 23;
    pub const COMANDO_DETENIDO: u8 = 24;
    pub const COMANDO_ABORTADO: u8 = 25;
    pub const DETENIDO: u8 = 26;
    pub const DETENIDO_LARGO_INVALIDO: u8 = 27;
    pub const DETENIDO_PAQUETE_CORTO: u8 = 28;
    pub const DESBORDE_ISOCRONO: u8 = 31;
    pub const ANCHO_BANDA_SECUNDARIO: u8 = 35;
    pub const TRANSACCION_PARTIDA: u8 = 36;
}

/// Nombre de un código de finalización.
pub fn nombre_codigo(codigo: u8) -> &'static str {
    match codigo {
        0 => "inválido",
        1 => "éxito",
        2 => "error de búfer de datos",
        3 => "babble detectado",
        4 => "error de transacción USB",
        5 => "error de TRB",
        6 => "STALL",
        7 => "error de recursos",
        8 => "error de ancho de banda",
        9 => "no hay ranuras disponibles",
        10 => "tipo de flujo inválido",
        11 => "ranura no habilitada",
        12 => "endpoint no habilitado",
        13 => "paquete corto",
        14 => "anillo vacío (underrun)",
        15 => "anillo desbordado (overrun)",
        16 => "anillo de eventos de VF lleno",
        17 => "error de parámetro",
        18 => "desborde de ancho de banda",
        19 => "error de estado del contexto",
        20 => "sin respuesta al ping",
        21 => "anillo de eventos lleno",
        22 => "aparato incompatible",
        23 => "servicio perdido",
        24 => "anillo de órdenes detenido",
        25 => "orden abortada",
        26 => "detenido",
        27 => "detenido por largo inválido",
        28 => "detenido por paquete corto",
        29 => "latencia de salida máxima demasiado grande",
        31 => "desborde de búfer isócrono",
        32 => "evento perdido",
        33 => "indefinido",
        34 => "identificador de flujo inválido",
        35 => "ancho de banda secundario",
        36 => "error de transacción dividida",
        192..=255 => "error del fabricante",
        _ => "código desconocido",
    }
}

// --- Contextos ----------------------------------------------------------------------------

/// Tipos de endpoint del contexto.
pub mod tipo_ep {
    pub const ISOCRONO_SALIDA: u32 = 1;
    pub const ISOCRONO_ENTRADA: u32 = 5;
    pub const BULK_SALIDA: u32 = 2;
    pub const INTERRUPCION_SALIDA: u32 = 3;
    pub const CONTROL: u32 = 4;
    pub const BULK_ENTRADA: u32 = 6;
    pub const INTERRUPCION_ENTRADA: u32 = 7;
}
