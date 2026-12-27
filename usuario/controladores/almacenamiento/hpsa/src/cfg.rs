//! Registros, tabla de configuración y formatos de las órdenes CISS. Los
//! desplazamientos salen de las estructuras de I-101.

/// Registros del BAR de memoria.
pub mod reg {
    pub const TIMBRE: usize = 0x20;
    pub const ESTADO_INTERRUPCION: usize = 0x30;
    pub const MASCARA_INTERRUPCION: usize = 0x34;
    pub const COLA_PEDIDOS: usize = 0x40;
    pub const COLA_RESPUESTAS: usize = 0x44;
    pub const ESTADO_SALIDA: usize = 0x9c;
    pub const LIMPIAR_SALIDA: usize = 0xa0;
    pub const BLOC: usize = 0xb0;
    /// En qué BAR está la tabla de configuración (desplazamiento del registro).
    pub const BAR_TABLA: usize = 0xb4;
    pub const LUGAR_TABLA: usize = 0xb8;
    /// Modo ioaccel 1: cola de respuestas elegida y sus índices.
    pub const ACEL1_COLA: usize = 0x1a0;
    pub const ACEL1_PRODUCTOR: usize = 0x1b8;
    pub const ACEL1_CONSUMIDOR: usize = 0x1bc;
    pub const LARGO: usize = 0x200;
}

/// Lo que dice el registro `BLOC` cuando el firmware está listo.
pub const FIRMWARE_LISTO: u32 = 0xffff_0000;
pub const FIFO_VACIA: u32 = 0xffff_ffff;
/// Máscaras de interrupción según el modo.
pub const SIN_INTERRUPCION_SIMPLE: u32 = 0x08;
pub const SIN_INTERRUPCION_RAPIDA: u32 = 0x05;
pub const HAY_INTERRUPCION_SIMPLE: u32 = 0x08;
pub const SALIDA_PENDIENTE: u32 = 0x01;

/// Timbre.
pub const PEDIR_CAMBIO: u32 = 0x0000_0001;
pub const LIMPIAR_SUCESOS: u32 = 0x0000_0040;

/// La tabla de configuración.
pub mod tabla {
    pub const FIRMA: usize = 0;
    pub const TRANSPORTES: usize = 8;
    pub const TRANSPORTE_ACTIVO: usize = 12;
    pub const PEDIR_TRANSPORTE: usize = 16;
    pub const ALTA_ORDENES: usize = 20;
    pub const ESPERA_AGRUPAR: usize = 24;
    pub const CUENTA_AGRUPAR: usize = 28;
    pub const ORDENES_SIMPLE: usize = 32;
    pub const METODOS: usize = 40;
    pub const LATIDO: usize = 60;
    pub const TRAMOS_MAXIMOS: usize = 68;
    pub const ORDENES_RAPIDO: usize = 84;
    pub const SOPORTE_TMF: usize = 100;
    pub const SOPORTE_VARIOS: usize = 0x78;
    pub const ACEL_TRAMOS: usize = 180;
    pub const ACEL_TABLA: usize = 184;
    pub const SUCESOS: usize = 188;
    pub const LIMPIAR: usize = 192;
    pub const LARGO: usize = 196;
}

/// Tabla de transporte del modo rápido.
pub mod trans {
    pub const BLOQUES: usize = 0;
    pub const TAMANO_COLA: usize = 32;
    pub const COLAS: usize = 36;
    pub const CONTADOR_BAJO: usize = 40;
    pub const CONTADOR_ALTO: usize = 44;
    pub const COLA0_BAJO: usize = 48;
    pub const COLA0_ALTO: usize = 52;
    pub const LARGO: usize = 56;
}

pub mod metodo {
    pub const SIMPLE: u32 = 0x02;
    pub const RAPIDO: u32 = 0x04;
    pub const ACEL1: u32 = 0x80;
    pub const ACEL2: u32 = 0x100;
    pub const ETIQUETAS_CORTAS: u32 = 0x2000_0000;
    pub const MSIX_DIRIGIDO: u32 = 1 << 30;
}

pub const AVISA_SUCESOS: u32 = 0x80;

/// Sucesos que obligan a mirar de nuevo qué hay.
pub const SUCESOS_QUE_CAMBIAN: u32 = (1 << 1) | (1 << 4) | (1 << 5) | (1 << 30) | (1 << 31);

/// La orden CISS: cabecera, pedido, descriptor de error y lista de tramos.
pub mod orden {
    pub const COLA: usize = 0;
    pub const TRAMOS_EN_ORDEN: usize = 1;
    pub const TRAMOS_TOTALES: usize = 2;
    pub const ETIQUETA: usize = 4;
    pub const LUN: usize = 12;
    pub const LARGO_CDB: usize = 20;
    pub const TIPO: usize = 21;
    pub const CDB: usize = 24;
    pub const ERROR_DIRECCION: usize = 40;
    pub const ERROR_LARGO: usize = 48;
    pub const TRAMOS: usize = 52;
    pub const MAXIMO_TRAMOS: usize = 31;
    pub const ULTIMO_TRAMO: u32 = 0x4000_0000;
    /// Lo que ocupa cada ranura: la orden y su error.
    pub const BYTES_RANURA: usize = 1024;
    pub const ERROR_EN_RANURA: usize = 640;
    pub const LARGO_ERROR: usize = 48;

    pub const TIPO_ORDEN: u8 = 0;
    pub const TIPO_MENSAJE: u8 = 1;
    pub const ATRIBUTO_SIMPLE: u8 = 4;
    pub const ESCRIBE: u8 = 1;
    pub const LEE: u8 = 2;
}

/// Información de error.
pub mod error {
    pub const ESTADO_SCSI: usize = 0;
    pub const LARGO_SENTIDO: usize = 1;
    pub const ESTADO: usize = 2;
    pub const RESTO: usize = 4;
    pub const SENTIDO: usize = 16;
    pub const MAXIMO_SENTIDO: usize = 32;

    pub const BIEN: u16 = 0;
    pub const ESTADO_DEL_APARATO: u16 = 1;
    pub const DATOS_DE_MENOS: u16 = 2;
    pub const DATOS_DE_MAS: u16 = 3;
    pub const INVALIDA: u16 = 4;
    pub const PROTOCOLO: u16 = 5;
    pub const HARDWARE: u16 = 6;
    pub const CONEXION_PERDIDA: u16 = 7;
    pub const ABORTADA: u16 = 8;
    pub const FALLO_EL_ABORTO: u16 = 9;
    pub const ABORTADA_SIN_PEDIRLO: u16 = 10;
    pub const PLAZO: u16 = 11;
    pub const NO_ABORTABLE: u16 = 12;
    pub const ACELERADOR_APAGADO: u16 = 14;
}

/// Órdenes propias del firmware.
pub const INFORMAR_LOGICAS: u8 = 0xc2;
pub const INFORMAR_FISICAS: u8 = 0xc3;
pub const CISS_LEER: u8 = 0xc0;
pub const PEDIR_MAPA: u8 = 0xc8;
pub const BMIC_LEER: u8 = 0x26;
pub const BMIC_ESCRIBIR: u8 = 0x27;
pub const BMIC_IDENTIFICAR_FISICO: u8 = 0x15;
pub const BMIC_VACIAR_CACHE: u8 = 0xc2;
pub const BMIC_FIJAR_DIAGNOSTICO: u8 = 0xf4;
pub const BMIC_PEDIR_DIAGNOSTICO: u8 = 0xf5;
pub const SIN_CACHE_DE_INFORME: u32 = 0x8000_0000;
/// Mensaje de reinicio y sus alcances.
pub const MENSAJE_REINICIO: u8 = 1;
pub const REINICIAR_DESTINO: u8 = 3;
pub const REINICIAR_LUN: u8 = 4;

/// Orden del camino directo 1.
pub mod acel1 {
    pub const DESTINO: usize = 0;
    pub const FUNCION: usize = 3;
    pub const ERROR: usize = 12;
    pub const LARGO_ERROR: usize = 18;
    pub const LUGAR_TRAMOS: usize = 20;
    pub const LARGO_DATOS: usize = 28;
    pub const BANDERAS: usize = 36;
    pub const CONTROL: usize = 60;
    pub const CDB: usize = 64;
    pub const CONTEXTO: usize = 96;
    pub const ETIQUETA: usize = 104;
    pub const DIRECCION: usize = 112;
    pub const LUN: usize = 120;
    pub const TRAMOS: usize = 128;
    pub const MAXIMO_TRAMOS: usize = 24;
    pub const PEDIDO_DE_DATOS: u16 = 0x4000;
    pub const HACIA_EL_DISCO: u32 = 0x0100_0000;
    pub const DESDE_EL_DISCO: u32 = 0x0200_0000;
    pub const FORMATO_CISS: u16 = 0x0013;
    pub const TIPO_EN_DIRECCION: u32 = 0x60;
}

/// Orden del camino directo 2.
pub mod acel2 {
    pub const TIPO: usize = 0;
    pub const DIRECCION: usize = 1;
    pub const NEXO: usize = 4;
    pub const ETIQUETA: usize = 8;
    pub const AJUSTE_BAJO: usize = 12;
    pub const CDB: usize = 16;
    pub const LARGO_DATOS: usize = 40;
    pub const CUANTOS_TRAMOS: usize = 45;
    pub const CLAVE: usize = 46;
    pub const ERROR_DIRECCION: usize = 48;
    pub const ERROR_LARGO: usize = 56;
    pub const AJUSTE_ALTO: usize = 60;
    pub const TRAMOS: usize = 64;
    pub const MAXIMO_TRAMOS: usize = 28;
    pub const RESPUESTA: usize = 512;
    pub const LARGO_RESPUESTA: usize = 52;
    pub const TIPO_ORDEN: u8 = 0x40;
    pub const HACIA_EL_HOST: u8 = 0x01;
    pub const HACIA_EL_DISCO: u8 = 0x02;
    pub const CIFRADA: u8 = 0x08;
    pub const ULTIMO_TRAMO: u8 = 0x40;
    /// En la respuesta.
    pub const SERVICIO: usize = 12;
    pub const ESTADO: usize = 13;
    pub const LARGO_SENTIDO: usize = 15;
    pub const SENTIDO: usize = 20;
    pub const SERVICIO_FALLO: u8 = 1;
    pub const ACELERADOR_APAGADO: u8 = 0x0e;
}
