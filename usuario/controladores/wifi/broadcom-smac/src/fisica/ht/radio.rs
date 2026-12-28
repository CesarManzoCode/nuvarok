//! La radio 2059: puesta en marcha con sus calibraciones de resistencia y de
//! filtros, y cambio de canal.

use alloc::format;

use controlador::{Fallo, espera};

use super::tablas::{self, Canal};
use crate::d11::D11;

/// Por dónde se llega a cada cadena y a las tres a la vez.
pub const RUTAS: [u16; 3] = [0x000, 0x400, 0x800];
const TODAS: u16 = 0xC00;
const TERCERA: u16 = 0x800;

const RCAL_AJUSTE: u16 = 0x004;
const PLL_MAESTRO: u16 = 0x011;
const PLL_ENCENDIDO: u16 = 0x02B;
const PLL_CAL_RESET: u16 = 0x02E;
const CRISTAL_2: u16 = 0x0C0;
const RCCAL_ORDEN: u16 = 0x13C;
const RCCAL_X1: u16 = 0x13D;
const RCCAL_TRC0: u16 = 0x13E;
const RCCAL_HECHA: u16 = 0x140;
const RCAL_ESTADO: u16 = 0x145;
const RCCAL_MAESTRO: u16 = 0x17F;

/// El registro de la capa que alimenta la radio.
const ORDEN_DE_RADIO: u16 = 0x810;
const ORDEN_FORZAR: u16 = 0x0001;
const ORDEN_ENCENDIDA: u16 = 0x0002;

/// Registros del sintetizador que cambian con el canal.
const SINTETIZADOR: [u16; 13] = [0x16, 0x17, 0x22, 0x25, 0x27, 0x28, 0x29, 0x2C, 0x2D, 0x37, 0x41, 0x43, 0x47];
/// Y los de cada cadena.
const DE_CADENA: [u16; 8] = [0x4A, 0x58, 0x5A, 0x6A, 0x6D, 0x6E, 0x92, 0x98];

fn esperar(d: &D11, reg: u16, bit: u16, plazo_us: u64, que: &str) -> Result<(), Fallo> {
    if !espera::hasta(plazo_us, || d.rad(reg) & bit == bit) {
        return Err(Fallo::protocolo(format!("la radio 2059 no acabó {que}")));
    }
    Ok(())
}

/// Alimenta la radio, le pone sus valores de partida y la calibra.
pub fn iniciar(d: &D11) -> Result<(), Fallo> {
    d.fis_y(ORDEN_DE_RADIO, !ORDEN_ENCENDIDA);
    d.fis_o(ORDEN_DE_RADIO, ORDEN_FORZAR);
    d.fis_y(ORDEN_DE_RADIO, !ORDEN_FORZAR);
    d.fis_o(ORDEN_DE_RADIO, ORDEN_ENCENDIDA);

    for &(reg, v) in &tablas::RADIO_2059 {
        d.pon_rad(TODAS | reg, v);
    }
    for ruta in RUTAS {
        d.rad_o(ruta | 0x146, 0x0003);
    }
    d.rad_o(PLL_CAL_RESET, 0x0078);
    d.rad_o(CRISTAL_2, 0x0080);
    espera::pausa_ms(2);
    d.rad_y(PLL_CAL_RESET, !0x0078);
    d.rad_y(CRISTAL_2, !0x0080);

    // Calibración de la resistencia, en la tercera cadena.
    d.rad_o(TERCERA | RCAL_AJUSTE, 0x0001);
    espera::pausa_us(20);
    d.rad_o(TERCERA | 0x0BF, 0x0001);
    d.rad_ms(TERCERA | 0x19B, 0x0003, 0x0002);
    d.rad_o(TERCERA | RCAL_AJUSTE, 0x0002);
    espera::pausa_us(200);
    d.rad_y(TERCERA | RCAL_AJUSTE, !0x0002);
    let resistencia = esperar(d, TERCERA | RCAL_ESTADO, 0x0001, 1_000_000, "la calibración de resistencia");
    d.rad_y(TERCERA | RCAL_AJUSTE, !0x0001);
    d.rad_o(0x00A, 0x0060);
    resistencia?;

    // Calibración de los filtros.
    for (maestro, trc) in [(0x61, 0xE9), (0x69, 0xD5), (0x73, 0x99)] {
        d.pon_rad(RCCAL_MAESTRO, maestro);
        d.pon_rad(RCCAL_X1, 0x6E);
        d.pon_rad(RCCAL_TRC0, trc);
        d.pon_rad(RCCAL_ORDEN, 0x55);
        let hecha = esperar(d, RCCAL_HECHA, 0x0002, 5_000_000, "la calibración de los filtros");
        d.pon_rad(RCCAL_ORDEN, 0x15);
        hecha?;
    }
    d.rad_y(RCCAL_MAESTRO, !0x0001);
    d.rad_y(PLL_MAESTRO, !0x0008);
    Ok(())
}

pub fn sintonizar(d: &D11, c: &Canal) {
    for (reg, &v) in SINTETIZADOR.into_iter().zip(&c.sintetizador) {
        d.pon_rad(reg, u16::from(v));
    }
    for ruta in RUTAS {
        for (reg, &v) in DE_CADENA.into_iter().zip(&c.cadena) {
            d.pon_rad(ruta | reg, u16::from(v));
        }
    }
    espera::pausa_us(50);
    d.rad_y(PLL_ENCENDIDO, !0x0001);
    d.rad_y(PLL_CAL_RESET, !0x0004);
    d.rad_o(PLL_CAL_RESET, 0x0004);
    d.rad_o(PLL_ENCENDIDO, 0x0001);
    espera::pausa_us(300);
}
