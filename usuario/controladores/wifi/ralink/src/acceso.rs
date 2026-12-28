//! Lo que cuelga de los registros: el procesador de banda base (BBP), la radio
//! (RFCSR y los registros de las radios viejas) y el MCU 8051 por su buzón.

use controlador::{Fallo, espera};
use mediatek_wifi::registros::hubo;

use crate::medio::Medio;
use crate::regs as r;

const PLAZO_US: u64 = 100_000;

fn bbp_libre(m: &mut dyn Medio) -> bool {
    hubo(m, PLAZO_US, r::BBP_CSR_CFG, r::BBP_CSR_BUSY, 0)
}

pub fn bbp_escribir(m: &mut dyn Medio, registro: u8, valor: u8) {
    if bbp_libre(m) {
        m.escribir(r::BBP_CSR_CFG, u32::from(valor) | u32::from(registro) << 8 | r::BBP_CSR_BUSY | r::BBP_CSR_RW_MODE);
    }
}

/// 0 si el BBP no contesta.
pub fn bbp_leer(m: &mut dyn Medio, registro: u8) -> u8 {
    if !bbp_libre(m) {
        return 0;
    }
    m.escribir(r::BBP_CSR_CFG, u32::from(registro) << 8 | r::BBP_CSR_READ | r::BBP_CSR_BUSY | r::BBP_CSR_RW_MODE);
    if !bbp_libre(m) {
        return 0;
    }
    m.leer(r::BBP_CSR_CFG) as u8
}

pub fn bbp_cambiar(m: &mut dyn Medio, registro: u8, quitar: u8, poner: u8) {
    let v = bbp_leer(m, registro);
    bbp_escribir(m, registro, v & !quitar | poner);
}

pub fn bbp_tabla(m: &mut dyn Medio, tabla: &[(u8, u8)]) {
    for &(registro, valor) in tabla {
        bbp_escribir(m, registro, valor);
    }
}

/// Las tablas indirectas del 5592 (GLRT por 195/196).
pub fn glrt(m: &mut dyn Medio, registro: u8, valor: u8) {
    bbp_escribir(m, 195, registro);
    bbp_escribir(m, 196, valor);
}

fn rf_libre(m: &mut dyn Medio) -> bool {
    hubo(m, PLAZO_US, r::RF_CSR_CFG, r::RF_CSR_BUSY, 0)
}

pub fn rf_escribir(m: &mut dyn Medio, registro: u8, valor: u8) {
    if rf_libre(m) {
        m.escribir(r::RF_CSR_CFG, u32::from(valor) | u32::from(registro) << 8 | r::RF_CSR_WRITE | r::RF_CSR_BUSY);
    }
}

pub fn rf_leer(m: &mut dyn Medio, registro: u8) -> u8 {
    if !rf_libre(m) {
        return 0;
    }
    m.escribir(r::RF_CSR_CFG, u32::from(registro) << 8 | r::RF_CSR_BUSY);
    if !rf_libre(m) {
        return 0;
    }
    m.leer(r::RF_CSR_CFG) as u8
}

pub fn rf_cambiar(m: &mut dyn Medio, registro: u8, quitar: u8, poner: u8) {
    let v = rf_leer(m, registro);
    rf_escribir(m, registro, v & !quitar | poner);
}

pub fn rf_tabla(m: &mut dyn Medio, tabla: &[(u8, u8)]) {
    for &(registro, valor) in tabla {
        rf_escribir(m, registro, valor);
    }
}

/// Un registro de las radios RF2xxx.
pub fn rf_viejo(m: &mut dyn Medio, valor: u32) {
    if hubo(m, PLAZO_US, r::RF_CSR_CFG0, r::RF_CSR_CFG0_BUSY, 0) {
        m.escribir(r::RF_CSR_CFG0, valor & 0x1fff_ffff | r::RF_CSR_CFG0_BUSY);
    }
}

/// Una orden al MCU del chip.
pub fn mcu(m: &mut dyn Medio, orden: u8, ficha: u8, arg0: u8, arg1: u8) -> Result<(), Fallo> {
    // El MCU está libre cuando el byte de dueño del buzón vuelve a cero.
    if !hubo(m, PLAZO_US, r::H2M_MAILBOX_CSR, 0xff00_0000, 0) {
        return Err(Fallo::plazo("que el MCU suelte su buzón"));
    }
    m.escribir(r::H2M_MAILBOX_CSR, u32::from(arg0) | u32::from(arg1) << 8 | u32::from(ficha) << 16 | 1 << 24);
    m.escribir(r::HOST_CMD_CSR, u32::from(orden));
    espera::pausa_us(100);
    Ok(())
}
