//! Los espacios de configuración de un enrutador, según la especificación USB4,
//! y lo propio de los Thunderbolt anteriores.

/// Espacios de configuración, con su código en los paquetes de control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Espacio {
    /// La tabla de saltos de un adaptador.
    Caminos = 0,
    Adaptador = 1,
    Enrutador = 2,
    Contadores = 3,
}

/// El menor identificador de salto que puede usar un túnel; los anteriores son
/// del protocolo. El NHI usa cualquiera desde 1.
pub const SALTO_MINIMO: u16 = 8;
/// Enrutadores en cadena como mucho, contando desde el del equipo.
pub const PROFUNDIDAD_USB4: u8 = 5;
pub const PROFUNDIDAD_TBT: u8 = 6;
/// Saltos de un camino como mucho: ida y vuelta por la raíz.
pub const SALTOS_MAXIMOS: usize = 14;

/// Qué es un adaptador (su palabra 2, bits 23..0).
pub mod tipo {
    pub const INACTIVO: u32 = 0;
    /// Un carril de un puerto físico.
    pub const CARRIL: u32 = 1;
    pub const NHI: u32 = 2;
    pub const DP_ENTRADA: u32 = 0x0E_0101;
    pub const DP_SALIDA: u32 = 0x0E_0102;
    pub const PCIE_ABAJO: u32 = 0x10_0101;
    pub const PCIE_ARRIBA: u32 = 0x10_0102;
    pub const USB3_ABAJO: u32 = 0x20_0101;
    pub const USB3_ARRIBA: u32 = 0x20_0102;
}

/// Capacidades de un enrutador y de sus adaptadores.
pub mod capacidad {
    pub const ENR_TMU: u8 = 3;
    pub const ENR_PROPIA: u8 = 5;
    pub const PROPIA_EVENTOS: u8 = 1;
    pub const PROPIA_TIEMPO: u8 = 3;
    pub const PROPIA_BAJO_CONSUMO: u8 = 4;
    pub const PROPIA_ENLACE: u8 = 6;

    pub const AD_CARRIL: u8 = 1;
    pub const AD_TIEMPO: u8 = 3;
    pub const AD_PROTOCOLO: u8 = 4;
    pub const AD_USB4: u8 = 6;
}

/// Espacio del enrutador.
pub mod enr {
    pub const CS_1: u32 = 1;
    pub const CS_3: u32 = 3;
    pub const CS_3_VALIDO: u32 = 1 << 31;
    /// Versión del administrador de conexiones que se anuncia.
    pub const CMUV_V1: u32 = 0x10;
    pub const CMUV_V2: u32 = 0x20;
    pub const CS_5: u32 = 5;
    pub const CS_5_DORMIR: u32 = 1 << 0;
    pub const CS_5_DESPERTAR_PCIE: u32 = 1 << 1;
    pub const CS_5_DESPERTAR_USB3: u32 = 1 << 2;
    pub const CS_5_DESPERTAR_DP: u32 = 1 << 3;
    /// El administrador no admite Thunderbolt 3.
    pub const CS_5_SIN_TBT3: u32 = 1 << 23;
    pub const CS_5_TUNEL_PCIE: u32 = 1 << 24;
    pub const CS_5_TUNEL_USB3: u32 = 1 << 25;
    pub const CS_5_XHCI_INTERNO: u32 = 1 << 26;
    pub const CS_5_CONFIGURACION_VALIDA: u32 = 1 << 31;
    pub const CS_6: u32 = 6;
    pub const CS_6_LISTO_PARA_DORMIR: u32 = 1 << 0;
    /// No es compatible con Thunderbolt 3.
    pub const CS_6_SIN_TBT3: u32 = 1 << 1;
    pub const CS_6_DESPERTO_PCIE: u32 = 1 << 2;
    pub const CS_6_DESPERTO_USB3: u32 = 1 << 3;
    pub const CS_6_XHCI_INTERNO: u32 = 1 << 18;
    pub const CS_6_CONFIGURACION_LISTA: u32 = 1 << 25;
    pub const CS_7: u32 = 7;
    pub const OPERACION_DATOS: u32 = 9;
    pub const OPERACION_METADATO: u32 = 25;
    pub const OPERACION: u32 = 26;
    pub const OPERACION_SIN_SOPORTE: u32 = 1 << 30;
    pub const OPERACION_VALIDA: u32 = 1 << 31;
}

/// Unidad de tiempo del enrutador, desde su capacidad.
pub mod tmu {
    pub const CS_0: u32 = 0;
    pub const CS_0_VENTANA: u32 = 0x7FF << 16;
    pub const CS_0_INTERRUMPIDO: u32 = 1 << 27;
    pub const CS_0_UNIDIRECCIONAL: u32 = 1 << 30;
    pub const CS_1: u32 = 1;
    pub const CS_3: u32 = 3;
    pub const CS_3_INTERVALO: u32 = 0xFFFF << 16;
    pub const CS_15: u32 = 15;
    pub const CS_18: u32 = 18;
    pub const CS_18_DELTA: u32 = 0xFF << 16;
    pub const CS_22: u32 = 22;
    pub const CS_24: u32 = 24;
    pub const CS_25: u32 = 25;

    // En el adaptador.
    pub const AD_3: u32 = 3;
    pub const AD_3_UNIDIRECCIONAL: u32 = 1 << 29;
    pub const AD_6: u32 = 6;
    pub const AD_6_SIN_SINCRONIA: u32 = 1 << 1;
    /// Titan Ridge: que la sincronía no se oponga a CL1 ni a CL2.
    pub const AD_6_SIN_OBJECIONES: u32 = 0b11 << 2;
    pub const AD_8: u32 = 8;
    pub const AD_8_PLAZO: u32 = 0x7FFF;
    pub const AD_8_MEJORADO: u32 = 1 << 15;
    pub const AD_8_UMBRAL: u32 = 0x3FF << 16;
    pub const AD_9: u32 = 9;
    pub const AD_9_REPETIR: u32 = 0xFF;
    pub const AD_9_SENTIDO: u32 = 0xFF << 8;
    pub const AD_9_INTERVALO: u32 = 0xFFFF << 16;

    // Capacidad propia de tiempo de los Thunderbolt 3.
    pub const PROPIA_9: u32 = 0x9;
    pub const PROPIA_9_OBJECIONES: u32 = 0b11 << 16;
    pub const PROPIA_26: u32 = 0x1A;
    pub const PROPIA_26_INTERRUMPIDO: u32 = 1 << 22;
}

/// Espacio de un adaptador: su comienzo.
pub mod ad {
    pub const CS_4: u32 = 4;
    pub const CS_4_SIN_CONTROL: u32 = 0x3FF;
    pub const CS_4_CERRADO: u32 = 1 << 31;
    pub const CS_5: u32 = 5;
    pub const CS_5_CREDITOS: u32 = 0x7F << 22;
    pub const CS_5_SIN_CALIENTE: u32 = 1 << 31;
}

/// Capacidad de carril.
pub mod carril {
    pub const CS_0: u32 = 0;
    /// Velocidad y ancho que admite.
    pub const CS_0_VELOCIDAD: u32 = 0xF << 16;
    pub const CS_0_ANCHO: u32 = 0x3F << 20;
    pub const CS_0_CL0S: u32 = 1 << 26;
    pub const CS_0_CL1: u32 = 1 << 27;
    pub const CS_0_CL2: u32 = 1 << 28;
    pub const CS_1: u32 = 1;
    /// Velocidad y ancho que se le piden.
    pub const CS_1_VELOCIDAD: u32 = 0xF;
    pub const CS_1_ANCHO: u32 = 0b11 << 4;
    pub const CS_1_ANCHO_UNO: u32 = 0b01 << 4;
    pub const CS_1_ANCHO_DOS: u32 = 0b11 << 4;
    pub const CS_1_ASIMETRIA: u32 = 0b11 << 6;
    pub const CS_1_ASIMETRIA_TX: u32 = 0b01 << 6;
    pub const CS_1_ASIMETRIA_RX: u32 = 0b10 << 6;
    pub const CS_1_CL0S: u32 = 1 << 10;
    pub const CS_1_CL1: u32 = 1 << 11;
    pub const CS_1_CL2: u32 = 1 << 12;
    pub const CS_1_APAGADO: u32 = 1 << 14;
    pub const CS_1_UNIR: u32 = 1 << 15;
    pub const CS_1_SECUNDARIO: u32 = 1 << 30;
}

/// Capacidad USB4 de un puerto.
pub mod puerto {
    pub const CS_1: u32 = 1;
    pub const CS_1_ESCRIBIR: u32 = 1 << 24;
    pub const CS_1_NO_RESPONDE: u32 = 1 << 25;
    pub const CS_1_ERROR: u32 = 1 << 26;
    pub const CS_1_PENDIENTE: u32 = 1 << 31;
    pub const CS_2: u32 = 2;
    pub const CS_18: u32 = 18;
    pub const CS_18_UNION: u32 = 1 << 8;
    /// El enlace está en modo compatible con Thunderbolt 3.
    pub const CS_18_TBT3: u32 = 1 << 9;
    pub const CS_18_CLX: u32 = 1 << 10;
    pub const CS_18_DESPERTO: u32 = 0b111 << 16;
    pub const CS_18_ASIMETRICO: u32 = 1 << 22;
    pub const CS_18_CAMBIANDO: u32 = 1 << 24;
    pub const CS_19: u32 = 19;
    pub const CS_19_REINICIAR: u32 = 1 << 0;
    pub const CS_19_CONFIGURADO: u32 = 1 << 3;
    pub const CS_19_ENTRE_EQUIPOS: u32 = 1 << 4;
    pub const CS_19_DESPERTAR_CONEXION: u32 = 1 << 16;
    pub const CS_19_DESPERTAR_DESCONEXION: u32 = 1 << 17;
    pub const CS_19_DESPERTAR_USB4: u32 = 1 << 18;
    pub const CS_19_ASIMETRIA: u32 = 1 << 24;
}

/// Adaptadores DisplayPort.
pub mod dp {
    pub const CS_0: u32 = 0;
    pub const CS_0_SALTO_VIDEO: u32 = 0x7FF << 16;
    pub const CS_0_AUX: u32 = 1 << 30;
    pub const CS_0_VIDEO: u32 = 1 << 31;
    pub const CS_1_SALTO_ENVIO: u32 = 0x7FF;
    pub const CS_1_SALTO_RECEPCION: u32 = 0x7FF << 11;
    pub const CS_2: u32 = 2;
    pub const CS_2_CARRILES: u32 = 0b111;
    pub const CS_2_HPD: u32 = 1 << 6;
    pub const CS_2_VELOCIDAD: u32 = 0b111 << 7;
    pub const CS_2_ENTERADO: u32 = 1 << 10;
    pub const CS_2_GRANO: u32 = 0b11 << 11;
    pub const CS_2_GRUPO: u32 = 0b111 << 13;
    pub const CS_2_ADMINISTRADOR: u32 = 0xF << 16;
    pub const CS_2_REPARTO: u32 = 1 << 20;
    pub const CS_2_ESTIMADO: u32 = 0xFF << 24;
    pub const CS_3: u32 = 3;
    pub const CS_3_LIMPIAR_HPD: u32 = 1 << 9;
    pub const CAP_LOCAL: u32 = 4;
    pub const CAP_REMOTA: u32 = 5;
    pub const ESTADO: u32 = 6;
    pub const ESTADO_ASIGNADO: u32 = 0xFF << 24;
    pub const ESTADO_SALUDO: u32 = 1 << 25;
    pub const ESTADO_USB4: u32 = 1 << 26;
    pub const CAP_COMUN: u32 = 7;
    pub const CAP_VELOCIDAD: u32 = 0xF << 8;
    pub const CAP_CARRILES: u32 = 0b111 << 12;
    pub const CAP_UHBR10: u32 = 1 << 17;
    pub const CAP_UHBR20: u32 = 1 << 18;
    pub const CAP_UHBR13_5: u32 = 1 << 19;
    pub const CAP_LTTPR_SIN_TRANSPARENTE: u32 = 1 << 27;
    pub const CAP_REPARTO: u32 = 1 << 28;
    pub const CAP_DPRX_LISTO: u32 = 1 << 31;
    pub const CS_8: u32 = 8;
    pub const CS_8_PEDIDO: u32 = 0xFF;
    pub const CS_8_REPARTO: u32 = 1 << 30;
    pub const CS_8_HAY_PEDIDO: u32 = 1 << 31;
}

pub mod pcie {
    pub const CS_0: u32 = 0;
    pub const CS_0_ENCENDIDO: u32 = 1 << 31;
    pub const CS_1: u32 = 1;
    /// Encapsulado ampliado, de USB4 v2.
    pub const CS_1_AMPLIADO: u32 = 1 << 0;
}

pub mod usb3 {
    pub const CS_0: u32 = 0;
    pub const CS_0_VALIDO: u32 = 1 << 30;
    pub const CS_0_ENCENDIDO: u32 = 1 << 31;
    pub const CS_1: u32 = 1;
    /// Ancho usado (palabra 1) y asignado (palabra 2), de subida y de bajada.
    pub const ANCHO_SUBIDA: u32 = 0xFFF;
    pub const ANCHO_BAJADA: u32 = 0xFFF << 12;
    pub const CS_1_ENTERADO: u32 = 1 << 31;
    pub const CS_2: u32 = 2;
    pub const CS_2_PEDIR: u32 = 1 << 31;
    pub const CS_3: u32 = 3;
    pub const CS_3_ESCALA: u32 = 0x3F;
    pub const CS_4: u32 = 4;
    /// La mayor velocidad que admite: 1 es 20 Gbit/s.
    pub const CS_4_VELOCIDAD: u32 = 0x7F << 12;
}

/// Una entrada de la tabla de saltos: dos palabras.
pub mod salto {
    pub const SIGUIENTE: u32 = 0x7FF;
    pub const SALIDA: u32 = 0x3F << 11;
    pub const CREDITOS: u32 = 0x7F << 17;
    pub const AHORRO: u32 = 1 << 24;
    pub const ENCENDIDO: u32 = 1 << 31;

    pub const PESO: u32 = 0xF;
    pub const PRIORIDAD: u32 = 0b111 << 8;
    pub const FRENAR_ENTRADA: u32 = 1 << 24;
    pub const FRENAR_SALIDA: u32 = 1 << 25;
    pub const COMPARTIR_ENTRADA: u32 = 1 << 26;
    pub const COMPARTIR_SALIDA: u32 = 1 << 27;
    /// Quedan paquetes por salir.
    pub const PENDIENTE: u32 = 1 << 28;
}

/// Controlador de enlace de los Thunderbolt 2 y 3, desde su capacidad.
pub mod lc {
    pub const DESCRIPTOR: u32 = 0x02;
    pub const IDENTIFICADOR: u32 = 0x03;
    pub const SUMIDEROS: u32 = 0x10;

    // Por puerto físico.
    pub const MODO: u32 = 0x26;
    pub const MODO_REINICIAR: u32 = 1;
    pub const USB: u32 = 0x2A;
    pub const USB_CONECTADO: u32 = 1 << 31;
    pub const ATRIBUTOS: u32 = 0x8D;
    pub const ATRIBUTOS_UNION: u32 = 1 << 12;
    pub const REPOSO: u32 = 0x96;
    pub const REPOSO_CONEXION: u32 = 1 << 1;
    pub const REPOSO_DESCONEXION: u32 = 1 << 2;
    pub const REPOSO_DP_CONEXION: u32 = 1 << 3;
    pub const REPOSO_DP_DESCONEXION: u32 = 1 << 4;
    pub const REPOSO_USB4: u32 = 1 << 5;
    pub const REPOSO_PCIE: u32 = 1 << 6;
    pub const REPOSO_CARRIL1: u32 = 1 << 16;
    pub const REPOSO_CARRIL1_EQUIPO: u32 = 1 << 17;
    pub const REPOSO_CARRIL2: u32 = 1 << 20;
    pub const REPOSO_CARRIL2_EQUIPO: u32 = 1 << 21;
    pub const REPOSO_INICIAR_CARRIL: u32 = 1 << 29;
    pub const REPOSO_ARRIBA: u32 = 1 << 30;
    pub const REPOSO_DORMIR: u32 = 1 << 31;
    pub const ENLACE: u32 = 0x97;
    pub const ENLACE_CLX: u32 = 1 << 18;
    pub const PEDIDO: u32 = 0xAD;
    pub const PEDIDO_XHCI: u32 = 1 << 31;
}

/// Capacidad propia de avisos de los Thunderbolt.
pub mod eventos {
    pub const CONTROL: u32 = 1;
    /// Con estos bits apagados llegan los avisos de conexión.
    pub const CONTROL_APAGADOS: u32 = 0x7C;
    pub const CONTROL_SIN_USB: u32 = 1 << 2;
    pub const EEPROM: u32 = 4;
    pub const DROM: u32 = 12;
    pub const PCIE_DATO: u32 = 0x1B;
    pub const PCIE_ORDEN: u32 = 0x1C;
}

/// Saca el campo que marca `mascara`.
pub const fn sacar(valor: u32, mascara: u32) -> u32 {
    (valor & mascara) >> mascara.trailing_zeros()
}

/// `valor` con el campo que marca `mascara` cambiado por `campo`.
pub const fn poner(valor: u32, mascara: u32, campo: u32) -> u32 {
    valor & !mascara | (campo << mascara.trailing_zeros()) & mascara
}
