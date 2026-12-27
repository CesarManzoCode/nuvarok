//! Lo propio de un bus I3C. Las transferencias SDR (y las de los aparatos I²C
//! que compartan el bus) van por `BusI2c`; esto es lo que I²C no tiene. Se llega
//! con `BusI2c::como_i3c`.

use alloc::vec::Vec;

use crate::avisos::Avisos;
use crate::buses::i2c::Tramo;
use crate::fallo::Fallo;

/// Un aparato al que se le repartió dirección dinámica.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AparatoI3c {
    pub direccion: u8,
    /// Identificador de 48 bits y registros BCR y DCR, si el chip los da.
    pub identidad: Option<(u64, u8, u8)>,
}

pub trait BusI3c: Send + Sync {
    fn aparatos(&self) -> Vec<AparatoI3c>;

    /// Una transferencia HDR-DDR con la orden `orden`, cuyo bit 7 dice si es de
    /// lectura. Los datos son palabras de 16 bits: un largo par, de 2 en adelante.
    fn transferir_hdr_ddr(&self, direccion: u8, orden: u8, tramo: Tramo<'_>, plazo_ms: u32) -> Result<(), Fallo>;

    /// Admite las interrupciones en banda del aparato: cada una llega como el
    /// aviso `aviso`, con la dirección en `datos[0]`, y sus bytes se recogen con
    /// `tomar_ibi`. `con_datos` es si el aparato manda bytes con ellas (bit 2
    /// de su BCR).
    fn activar_ibi(&self, direccion: u8, con_datos: bool, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;

    fn desactivar_ibi(&self, direccion: u8) -> Result<(), Fallo>;

    /// Los bytes de la interrupción más antigua sin recoger.
    fn tomar_ibi(&self, direccion: u8) -> Option<Vec<u8>>;
}
