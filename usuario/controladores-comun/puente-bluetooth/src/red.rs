//! Una interfaz de red PAN (BNEP) vista por el módulo de `red`.

/// Bus con que se publica: `Regla::otro(BUS, "*")`.
pub const BUS: &str = "bluetooth-pan";

/// Del servicio al módulo.
pub mod aviso {
    /// Lo primero: la MAC propia (6 bytes), la del otro (6) y el nombre.
    pub const INTERFAZ: u32 = 1;
    /// Una trama Ethernet recibida.
    pub const TRAMA: u32 = 2;
    /// `u8`: 1 si hay enlace.
    pub const ENLACE: u32 = 3;
    /// El servicio terminó de mandar `u32` tramas: hay lugar para más.
    pub const LUGAR: u32 = 4;
}

/// Del módulo al servicio.
pub mod pedido {
    /// Una trama Ethernet por mandar (sin respuesta).
    pub const TRAMA: u32 = 1;
    /// Filtro de tipos de protocolo y de multidifusión no usados: el módulo
    /// recibe todo.
    pub const LISTO: u32 = 2;
}

/// Tramas sin confirmar que el módulo puede tener en camino.
pub const VENTANA: u32 = 32;
