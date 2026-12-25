//! Formatos de la interfaz con los programas: códigos de salida, eventos,
//! detalle de E/S y de fallos de la tabla anidada y atributos de segmento.
//!
//! Son los de SVM (manual AMD64, volumen 2, capítulo 15 y apéndice C): en AMD
//! los escribe el procesador y en Intel los arma `intel::salidas` a partir de
//! lo que informa el VMCS, para que el mismo programa corra en los dos.

/// Códigos de salida (EXITCODE).
pub mod salida {
    /// Lectura de CRn: este código más n.
    pub const LECTURA_CR0: u64 = 0x00;
    /// Escritura de CRn: este código más n.
    pub const ESCRITURA_CR0: u64 = 0x10;
    /// Lectura de DRn: este código más n.
    pub const LECTURA_DR0: u64 = 0x20;
    /// Escritura de DRn: este código más n.
    pub const ESCRITURA_DR0: u64 = 0x30;
    pub const EXCEPCION_0: u64 = 0x40;
    pub const EXCEPCION_DB: u64 = 0x41;
    pub const EXCEPCION_AC: u64 = 0x51;
    pub const EXCEPCION_MC: u64 = 0x52;
    pub const INTR: u64 = 0x60;
    pub const NMI: u64 = 0x61;
    pub const SMI: u64 = 0x62;
    pub const INIT: u64 = 0x63;
    pub const VINTR: u64 = 0x64;
    pub const CR0_SELECTIVO: u64 = 0x65;
    pub const LECTURA_IDTR: u64 = 0x66;
    pub const LECTURA_GDTR: u64 = 0x67;
    pub const LECTURA_LDTR: u64 = 0x68;
    pub const LECTURA_TR: u64 = 0x69;
    pub const ESCRITURA_IDTR: u64 = 0x6A;
    pub const ESCRITURA_GDTR: u64 = 0x6B;
    pub const ESCRITURA_LDTR: u64 = 0x6C;
    pub const ESCRITURA_TR: u64 = 0x6D;
    pub const RDTSC: u64 = 0x6E;
    pub const RDPMC: u64 = 0x6F;
    pub const CPUID: u64 = 0x72;
    pub const RSM: u64 = 0x73;
    pub const IRET: u64 = 0x74;
    pub const INVD: u64 = 0x76;
    pub const PAUSE: u64 = 0x77;
    pub const HLT: u64 = 0x78;
    pub const INVLPG: u64 = 0x79;
    pub const IOIO: u64 = 0x7B;
    pub const MSR: u64 = 0x7C;
    pub const CAMBIO_TAREA: u64 = 0x7D;
    pub const APAGADO: u64 = 0x7F;
    pub const VMMCALL: u64 = 0x81;
    pub const RDTSCP: u64 = 0x87;
    pub const WBINVD: u64 = 0x89;
    pub const MONITOR: u64 = 0x8A;
    pub const MWAIT: u64 = 0x8B;
    pub const XSETBV: u64 = 0x8D;
    /// Fallo de la tabla de páginas anidada.
    pub const NPF: u64 = 0x400;
    /// Estado del invitado inválido: el procesador no entró.
    pub const INVALIDO: u64 = u64::MAX;
}

/// Formato de EVENTINJ y EXITINTINFO.
pub mod evento {
    pub const VECTOR: u64 = 0xFF;
    pub const TIPO: u64 = 0x7 << 8;
    pub const TIPO_INTR: u64 = 0 << 8;
    pub const TIPO_NMI: u64 = 2 << 8;
    pub const TIPO_EXCEPCION: u64 = 3 << 8;
    pub const TIPO_SOFTWARE: u64 = 4 << 8;
    /// Lleva código de error.
    pub const EV: u64 = 1 << 11;
    /// Reservados, deben ser cero.
    pub const RESERVADOS: u64 = 0x7FFF_F000;
    pub const VALIDO: u64 = 1 << 31;
    pub const DESPLAZAMIENTO_CODIGO: u32 = 32;
}

/// EXITINFO1 de una salida IOIO.
pub mod ioio {
    pub const ENTRADA: u64 = 1 << 0;
    pub const CADENA: u64 = 1 << 2;
    pub const REPETIDA: u64 = 1 << 3;
    pub const TAMANO_8: u64 = 1 << 4;
    pub const TAMANO_16: u64 = 1 << 5;
    pub const TAMANO_32: u64 = 1 << 6;
    pub const DIRECCION_16: u64 = 1 << 7;
    pub const DIRECCION_32: u64 = 1 << 8;
    pub const DIRECCION_64: u64 = 1 << 9;
    /// Segmento efectivo de una instrucción de cadena (ES, CS, SS, DS, FS, GS).
    pub const DESPLAZAMIENTO_SEGMENTO: u32 = 10;
    pub const DESPLAZAMIENTO_PUERTO: u32 = 16;
}

/// Código de error de un fallo de la tabla anidada (EXITINFO1).
pub mod npf {
    pub const PRESENTE: u64 = 1 << 0;
    pub const ESCRITURA: u64 = 1 << 1;
    /// Siempre en uno: todo acceso a la tabla anidada cuenta como de usuario.
    pub const USUARIO: u64 = 1 << 2;
    pub const RESERVADO: u64 = 1 << 3;
    pub const EJECUCION: u64 = 1 << 4;
    /// El fallo fue en la traducción final del acceso.
    pub const TRADUCCION_FINAL: u64 = 1 << 32;
    /// El fallo fue al recorrer las tablas del invitado.
    pub const RECORRIDO: u64 = 1 << 33;
}

/// EXITINFO1 de un acceso a CR o DR por `MOV`: el bit 63 y, en 3:0, el registro general.
pub const ACCESO_POR_MOV: u64 = 1 << 63;

/// EXITINFO2 de un cambio de tarea.
pub mod cambio_tarea {
    pub const POR_IRET: u64 = 1 << 36;
    pub const POR_SALTO: u64 = 1 << 38;
    pub const CON_CODIGO: u64 = 1 << 44;
    pub const RF: u64 = 1 << 48;
}

/// Atributos de segmento en formato VMCB (12 bits).
pub mod atributos {
    pub const L: u16 = 1 << 9;
    pub const D: u16 = 1 << 10;
}
