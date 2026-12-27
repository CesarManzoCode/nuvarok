//! Las direcciones de DCN 2.1 que `dcn::vista` sabe encontrar en las demás
//! versiones, por grupos de instancias.

use super::registros as r;

pub const PASO_HUBP: u32 = r::PASO_HUBP;
pub const HUBP: [u32; 11] = [
    r::HUBP_FORMATO,
    r::HUBP_MOSAICO,
    r::HUBP_VISTA_INICIO,
    r::HUBP_VISTA_TAMANO,
    r::HUBP_CONTROL,
    r::HUBP_PASO,
    r::HUBP_DIR_BAJA,
    r::HUBP_DIR_ALTA,
    r::HUBP_SUPERFICIE,
    r::HUBP_CAMBIO,
    r::HUBP_RETORNO,
];
/// Control del puntero en el DPP; su escala está tres después.
pub const DPP_CURSOR: u32 = r::DPP_CURSOR;
pub const DPP: u32 = r::DPP_CONTROL;
pub const PASO_DPP: u32 = r::PASO_DPP;
/// Desde aquí las instancias son de conectores y codificadores.
pub const CONECTORES: u32 = r::I2C_CONTROL;
pub const DIG_BE: u32 = r::DIG_BE;
pub const DIG_BE_HABILITADO: u32 = r::DIG_BE_HABILITADO;
pub const BASE_HUBBUB: u32 = r::BASE_HUBBUB;
/// Lugares en `HUBP`.
pub const FORMATO: usize = 0;
pub const MOSAICO: usize = 1;
pub const VISTA_INICIO: usize = 2;
pub const VISTA_TAMANO: usize = 3;
pub const PASO_LINEA: usize = 5;
pub const DIR_BAJA: usize = 6;
pub const DIR_ALTA: usize = 7;
pub const CAMBIO: usize = 9;
pub const RETORNO: usize = 10;

pub const MEZCLA: u32 = r::MPCC_ARRIBA;
pub const PASO_MEZCLA: u32 = r::PASO_MPCC;
pub const MEZCLA_SALIDA: u32 = r::MPC_SALIDA;
pub const PASO_MEZCLA_SALIDA: u32 = r::PASO_MPC_SALIDA;
pub const SALIDA: u32 = r::OPTC_ENTRADA;
pub const PASO_SALIDA: u32 = r::PASO_ODM;

pub const OTG: u32 = r::OTG_H_TOTAL;
pub const PASO_OTG: u32 = r::PASO_OTG;
pub const OTG_MOVIDOS: [u32; 6] =
    [r::OTG_V_BORRADO, r::OTG_V_SINC, r::OTG_V_SINC_POL, r::OTG_CONTROL, r::OTG_ENTRELAZADO, r::OTG_CUADROS];

pub const DIG: [u32; 4] = [r::DIG_FE, r::DIG_BE, r::DIG_BE_HABILITADO, r::DP_CARRILES];
pub const PASO_DIG: u32 = r::PASO_DIG;
pub const HPD: u32 = r::HPD_ESTADO;
pub const PASO_HPD: u32 = r::PASO_HPD;
pub const AUX: u32 = r::AUX_CONTROL;
pub const PASO_AUX: u32 = r::PASO_AUX;
pub const PINES_DDC: u32 = r::PATA_DDC;
pub const PASO_PINES_DDC: u32 = r::PASO_PATA_DDC;

pub const BASE_MICROSEGUNDO: u32 = r::BASE_MICROSEGUNDO;
/// El contador de 100 MHz (SMUIO, segmento 1).
pub const CONTADOR_ALTO: u32 = 0x25;
pub const CONTADOR_BAJO: u32 = 0x26;

/// Los tiempos de la salida `i` corren.
pub fn tiempos_en_marcha(regs: &dyn crate::interfaz::Registros, i: usize) -> bool {
    super::salida::encendida(r::Puerto::nuevo(regs), i)
}
