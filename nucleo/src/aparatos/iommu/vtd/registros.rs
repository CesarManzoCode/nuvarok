//! Registros de una unidad VT-d (especificación, capítulo 11).

/// Desplazamientos en la ventana.
pub const VERSION: u64 = 0x00;
pub const CAPACIDADES: u64 = 0x08;
pub const CAPACIDADES_EXT: u64 = 0x10;
pub const MANDO: u64 = 0x18;
pub const ESTADO: u64 = 0x1C;
pub const RAIZ: u64 = 0x20;
pub const CONTEXTO: u64 = 0x28;
pub const FALLOS_ESTADO: u64 = 0x34;
pub const FALLOS_CONTROL: u64 = 0x38;
pub const FALLOS_DATO: u64 = 0x3C;
pub const FALLOS_DIRECCION: u64 = 0x40;
pub const FALLOS_DIRECCION_ALTA: u64 = 0x44;
pub const PMR_CONTROL: u64 = 0x64;
pub const COLA_CABEZA: u64 = 0x80;
pub const COLA_FIN: u64 = 0x88;
pub const COLA_DIRECCION: u64 = 0x90;
pub const COLA_ERROR: u64 = 0xB0;
pub const REMAPEO: u64 = 0xB8;

/// Bits de `MANDO` y `ESTADO` (misma posición en los dos).
pub mod mando {
    pub const TRADUCIR: u32 = 1 << 31;
    pub const PONER_RAIZ: u32 = 1 << 30;
    pub const VACIAR_ESCRITURAS: u32 = 1 << 27;
    pub const COLA: u32 = 1 << 26;
    pub const REMAPEAR: u32 = 1 << 25;
    pub const PONER_REMAPEO: u32 = 1 << 24;
    pub const COMPATIBLES: u32 = 1 << 23;
    /// Lo que hay que conservar de `ESTADO` al escribir `MANDO`: los pedidos
    /// de una sola vez no se repiten.
    pub const CONSERVAR: u32 = 0x96FF_FFFF;
}

/// Bits de `CAPACIDADES`.
pub mod cap {
    pub const VACIAR_ESCRITURAS: u64 = 1 << 4;
    pub const PMR_BAJA: u64 = 1 << 5;
    pub const PMR_ALTA: u64 = 1 << 6;
    pub const MODO_CACHE: u64 = 1 << 7;
    pub const LECTURA_VACIA: u64 = 1 << 22;
    pub const POR_PAGINAS: u64 = 1 << 39;
    pub const DRENAR_ESCRITURAS: u64 = 1 << 54;
    pub const DRENAR_LECTURAS: u64 = 1 << 55;
    pub const PRIMER_NIVEL_1G: u64 = 1 << 56;
}

/// Bits de `CAPACIDADES_EXT`.
pub mod ecap {
    pub const COHERENTE: u64 = 1 << 0;
    pub const COLA: u64 = 1 << 1;
    pub const TLB_APARATO: u64 = 1 << 2;
    pub const REMAPEO: u64 = 1 << 3;
    pub const X2APIC: u64 = 1 << 4;
    pub const PASO: u64 = 1 << 6;
    pub const FORZAR_COHERENCIA: u64 = 1 << 7;
    pub const FRENO_TLB: u64 = 1 << 41;
    pub const ESCALABLE: u64 = 1 << 43;
    pub const SEGUNDO_NIVEL: u64 = 1 << 46;
    pub const PRIMER_NIVEL: u64 = 1 << 47;
    pub const TABLAS_COHERENTES: u64 = 1 << 48;
    pub const X2APIC_OBLIGADO: u64 = 1 << 61;
}

/// Bits de `FALLOS_ESTADO`.
pub mod fallos {
    pub const DESBORDE: u32 = 1 << 0;
    pub const PENDIENTE: u32 = 1 << 1;
    pub const COLA: u32 = 1 << 4;
    pub const RESPUESTA: u32 = 1 << 5;
    pub const VENCIDA: u32 = 1 << 6;
}

/// `FALLOS_CONTROL`: interrupción enmascarada.
pub const FALLOS_ENMASCARADOS: u32 = 1 << 31;

/// `RAIZ`: modo escalable (TTM = 01).
pub const RAIZ_ESCALABLE: u64 = 0b01 << 10;
/// `COLA_DIRECCION`: descriptores de 256 bits.
pub const COLA_ANCHA: u64 = 1 << 11;
/// `REMAPEO`: destinos de 32 bits (x2APIC).
pub const REMAPEO_X2APIC: u64 = 1 << 11;

/// `PMR_CONTROL`: habilitar y estado.
pub const PMR_HABILITAR: u32 = 1 << 31;
pub const PMR_ESTADO: u32 = 1 << 0;

/// Invalidación por registros: pedido en curso (`CONTEXTO` e IOTLB), y campo
/// de granularidad hecha (0 = rechazada).
pub const PEDIDO: u64 = 1 << 63;
pub const CONTEXTO_HECHO: u64 = 0b11 << 59;
pub const IOTLB_HECHO: u64 = 0b11 << 57;
