//! Los avisos del firmware: llegan como tramas Ethernet de tipo 0x886c con la
//! marca de Broadcom, todo en orden de red.

use controlador::familias::wifi::Mac;

/// Tipo Ethernet de los avisos.
const TIPO: u16 = 0x886C;
const MARCA: [u8; 3] = [0x00, 0x10, 0x18];
/// Subtipo de usuario que dice que es un aviso.
const DE_AVISO: u16 = 1;
/// Ethernet (14), cabecera de Broadcom (10) y la del aviso (48).
const CABECERA: usize = 72;

pub const SET_SSID: u32 = 0;
pub const AUTENTICACION: u32 = 3;
pub const DESAUTENTICADO: u32 = 5;
pub const DESAUTENTICA: u32 = 6;
pub const ASOCIACION: u32 = 7;
pub const ASOCIA: u32 = 8;
pub const REASOCIA: u32 = 10;
pub const DISOCIADO: u32 = 11;
pub const DISOCIA: u32 = 12;
pub const ENLACE: u32 = 16;
pub const ERROR_MIC: u32 = 17;
pub const CAMBIO_DE_PUNTO: u32 = 19;
pub const SUPLICANTE: u32 = 46;
pub const PAIS: u32 = 47;
pub const RESULTADO_BUSQUEDA: u32 = 69;
/// El firmware creó, quitó o cambió una interfaz.
pub const INTERFAZ: u32 = 54;
/// `INTERFAZ`: la creó.
pub const INTERFAZ_NUEVA: u8 = 1;
/// Los de SAE desde el equipo, solo en el firmware de Cypress.
pub const PIDE_SAE: u32 = 187;
pub const TRAMA_SAE: u32 = 188;

/// Los códigos que se piden al firmware, además de los de SAE.
pub const PEDIDOS: [u32; 16] = [
    SET_SSID,
    AUTENTICACION,
    DESAUTENTICADO,
    DESAUTENTICA,
    ASOCIACION,
    ASOCIA,
    REASOCIA,
    DISOCIADO,
    DISOCIA,
    ENLACE,
    ERROR_MIC,
    CAMBIO_DE_PUNTO,
    SUPLICANTE,
    PAIS,
    RESULTADO_BUSQUEDA,
    INTERFAZ,
];

/// Estados de un aviso.
pub const BIEN: u32 = 0;
pub const PARCIAL: u32 = 8;
/// `SUPLICANTE`: el saludo de claves terminó.
pub const SUPLICANTE_LISTO: u32 = 6;
/// Bit de `marcas` de `ENLACE`: subió.
pub const SUBIO: u16 = 1;
/// Bit de `marcas` de `ERROR_MIC`: la de grupo.
pub const DE_GRUPO: u16 = 4;

pub struct Aviso<'a> {
    pub marcas: u16,
    pub codigo: u32,
    pub estado: u32,
    pub motivo: u32,
    pub mac: Mac,
    /// El índice de la interfaz en el firmware.
    pub interfaz: u8,
    pub datos: &'a [u8],
}

fn be16(d: &[u8], en: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(en..en + 2)?.try_into().ok()?))
}

fn be32(d: &[u8], en: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(en..en + 4)?.try_into().ok()?))
}

/// Si la trama es un aviso del firmware, con o sin contenido entero.
pub fn es_aviso(trama: &[u8]) -> bool {
    be16(trama, 12) == Some(TIPO)
}

pub fn leer(trama: &[u8]) -> Option<Aviso<'_>> {
    if be16(trama, 12)? != TIPO || trama.get(19..22)? != MARCA || be16(trama, 22)? != DE_AVISO {
        return None;
    }
    let largo = usize::try_from(be32(trama, 44)?).ok()?;
    let datos = trama.get(CABECERA..CABECERA.checked_add(largo)?)?;
    Some(Aviso {
        marcas: be16(trama, 26)?,
        codigo: be32(trama, 28)?,
        estado: be32(trama, 32)?,
        motivo: be32(trama, 36)?,
        mac: trama.get(48..54)?.try_into().ok()?,
        interfaz: *trama.get(70)?,
        datos,
    })
}
