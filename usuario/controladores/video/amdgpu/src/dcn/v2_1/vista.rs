//! Las direcciones de DCN 2.1 que `dcn::vista` sabe encontrar en las demás
//! versiones, por grupos de instancias.

use super::registros as r;

/// Control del puntero en el DPP; su escala está tres después.
pub const DPP_CURSOR: u32 = r::DPP_CURSOR;
pub const DPP: u32 = r::DPP_CONTROL;
pub const PASO_DPP: u32 = r::PASO_DPP;
/// Desde aquí las instancias son de conectores y codificadores.
pub const CONECTORES: u32 = r::I2C_CONTROL;
pub const DIG_BE: u32 = r::DIG_BE;
pub const DIG_BE_HABILITADO: u32 = r::DIG_BE_HABILITADO;
pub const BASE_HUBBUB: u32 = r::BASE_HUBBUB;
/// El contador de 100 MHz (SMUIO, segmento 1).
pub const CONTADOR_ALTO: u32 = 0x25;
pub const CONTADOR_BAJO: u32 = 0x26;

/// Los tiempos de la salida `i` corren.
pub fn tiempos_en_marcha(regs: &dyn crate::interfaz::Registros, i: usize) -> bool {
    super::salida::encendida(r::Puerto::nuevo(regs), i)
}
