//! Un aparato HID (clásico o sobre GATT) visto por el módulo de `entrada`.

/// Bus con que se publica: `Regla::otro(BUS, "*")`.
pub const BUS: &str = "bluetooth-hid";

/// Del servicio al módulo.
pub mod aviso {
    /// Lo primero: fabricante, producto y versión (`u16`), nombre y descriptor
    /// de informes (con largo).
    pub const DESCRIPTOR: u32 = 1;
    /// Un informe de entrada entero, con su byte de número si el descriptor los
    /// numera.
    pub const INFORME: u32 = 2;
    /// El aparato se volvió a conectar: hay que prepararlo otra vez.
    pub const REINICIADO: u32 = 3;
}

/// Del módulo al servicio.
pub mod pedido {
    /// Tipo de informe (`u8`: 1 entrada, 2 salida, 3 característica), número
    /// (`u8`) y largo (`u16`) → el informe.
    pub const PEDIR: u32 = 1;
    /// Tipo, número y el informe entero.
    pub const PONER: u32 = 2;
    /// `u8`: 1 si puede despertar al equipo.
    pub const SUSPENDER: u32 = 3;
    pub const REANUDAR: u32 = 4;
}
