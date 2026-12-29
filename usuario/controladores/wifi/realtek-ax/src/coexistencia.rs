//! Convivencia con el Bluetooth del mismo chip: se enciende el árbitro de
//! hardware (PTA), que da la antena a quien la pide, con las respuestas y las
//! balizas del wifi por delante. Los turnos según lo que esté haciendo el
//! Bluetooth los pone `reparto`.

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Regs;

use crate::banda_base::{self, TODO_RF, rf_escribir};
use crate::be::phy;
use crate::chip::Chip;
use crate::transporte::Bus;

/// Escribe en el bloque de LTE, que está detrás de una ventana propia.
fn escribir_lte(r: &mut Regs<Bus>, dir: u32, valor: u32) -> Result<(), Fallo> {
    if !espera::hasta(50_000, || r.l8(0xdaf3) & 1 << 5 != 0) {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "la ventana del árbitro de antena no quedó libre"));
    }
    r.e32(0xdaf4, valor);
    r.e32(0xdaf0, 0xc00f_0000 | dir);
    Ok(())
}

fn leer_lte(r: &mut Regs<Bus>, dir: u32) -> Result<u32, Fallo> {
    if !espera::hasta(50_000, || r.l8(0xdaf3) & 1 << 5 != 0) {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "la ventana del árbitro de antena no quedó libre"));
    }
    r.e32(0xdaf0, 0x800f_0000 | dir);
    Ok(r.l32(0xdaf8))
}

/// Qué hace cada cadena mientras la antena es del Bluetooth.
fn mascara_de_envio(r: &mut Regs<Bus>, chip: Chip, cadena: u8, grupo: u32, valor: u32) -> Result<(), Fallo> {
    rf_escribir(r, chip, cadena, 0xef, TODO_RF, 0x20000)?;
    rf_escribir(r, chip, cadena, 0x33, TODO_RF, grupo)?;
    rf_escribir(r, chip, cadena, 0x3f, TODO_RF, valor)?;
    rf_escribir(r, chip, cadena, 0xef, TODO_RF, 0)
}

/// Deja arbitrando las antenas. `rfe` es el tipo de placa, que dice si el
/// Bluetooth tiene antena propia o la comparte.
pub fn iniciar(r: &mut Regs<Bus>, chip: Chip, rfe: u8) -> Result<(), Fallo> {
    if chip == Chip::R8852c {
        return iniciar_8852c(r, rfe);
    }
    let compartida = if chip == Chip::R8851b { rfe == 0 || rfe % 3 == 1 } else { rfe == 0 || rfe % 2 == 1 };
    let reciente = chip == Chip::R8852bt;

    // El árbitro, en modo Realtek y con las patillas hacia dentro.
    r.poner8(0x40, 1 << 5);
    if !reciente {
        r.poner8(0xda20, 1 << 1);
    }
    r.poner8(0xda35, 1);
    r.poner8(0xda40, 1 << 2 | 1 << 3);
    r.poner8(0xda42, 1);
    if !reciente {
        r.quitar8(0xcc07, 1 << 1);
    }
    let cca = r.l16(0xc340);
    r.e16(0xc340, (cca | 1 << 5) & !(1 << 9));
    let lte = leer_lte(r, 0x3c)?;
    escribir_lte(r, 0x3c, lte & (1 << 8))?;
    let modo = r.l8(0x40) & !0xc0;
    r.e8(0x40, modo);
    r.poner8(0xda4c, 1);
    let tasa = r.l8(0xda6c) & !0x3f;
    r.e8(0xda6c, tasa | 5);
    let sentido = r.l8(0x41);
    r.e8(0x41, sentido & !(1 << 2) | 1 << 1);

    // Las respuestas de envío y las balizas del wifi van por delante.
    r.poner32(0xda30, 1 << 3);
    r.poner32(0xda10, 1 << 8);
    for cadena in 0..banda_base::cadenas(chip) {
        rf_escribir(r, chip, cadena, 0x02, TODO_RF, 0)?;
    }
    // Grupos 0 (espectro ensanchado), 2 (envío) y 3 (recepción).
    if chip == Chip::R8851b {
        // Con una cadena, los grupos se numeran 0 (ensanchado), 1 (envío) y 2
        // (recepción), más tres si la antena es compartida.
        let base = if compartida { 3 } else { 0 };
        mascara_de_envio(r, chip, 0, base, 0x5ff)?;
        mascara_de_envio(r, chip, 0, base + 2, 0x5df)?;
        mascara_de_envio(r, chip, 0, base + 1, if compartida { 0x55f } else { 0x5ff })?;
    } else if chip == Chip::R8852a {
        // Su Bluetooth está en la cadena B: compartida, las dos quedan libres
        // con él a la escucha y la A también mientras envía.
        let ensanchado = if compartida { 0x5ff } else { 0x5df };
        mascara_de_envio(r, chip, 0, 0, ensanchado)?;
        mascara_de_envio(r, chip, 1, 0, ensanchado)?;
        if compartida {
            mascara_de_envio(r, chip, 0, 2, 0x5ff)?;
        }
    } else if compartida {
        mascara_de_envio(r, chip, 0, 0, 0x5ff)?;
        mascara_de_envio(r, chip, 1, 0, 0x5ff)?;
        mascara_de_envio(r, chip, 0, 2, 0x5ff)?;
        mascara_de_envio(r, chip, 1, 2, 0x55f)?;
    } else {
        mascara_de_envio(r, chip, 0, 0, 0x5df)?;
        mascara_de_envio(r, chip, 1, 0, 0x5df)?;
        mascara_de_envio(r, chip, 0, 2, 0x5ff)?;
        mascara_de_envio(r, chip, 1, 2, 0x5ff)?;
    }
    if reciente {
        mascara_de_envio(r, chip, 0, 3, 0x5df)?;
        mascara_de_envio(r, chip, 1, 3, 0x5df)?;
    }
    r.e32(0xda2c, 0xf0ff_ffff);
    r.poner32(0xda40, 1 << 16 | 1 << 2);

    // Ninguna concesión forzada: decide el árbitro, gobernado desde el wifi.
    escribir_lte(r, 0x38, 0)?;
    r.poner8(0x73, 1 << 2);
    r.comprobar("encender el árbitro de antena con el Bluetooth")
}

/// El 8852C tiene otro árbitro: se enciende en modo Realtek y las concesiones
/// quedan en manos del hardware.
fn iniciar_8852c(r: &mut Regs<Bus>, rfe: u8) -> Result<(), Fallo> {
    let compartida = rfe == 0 || rfe % 2 == 1;
    r.poner32(0xda00, 1 << 31 | 1 << 16);
    r.poner32(0xda10, 1);
    let cca = r.l16(0xc340);
    r.e16(0xc340, (cca | 1 << 5) & !(1 << 9));
    r.poner_campo32(0xda00, 0x0300_0000, 0);
    r.poner_campo32(0xda04, 0xff, 5);
    // Las respuestas de envío y las balizas del wifi van por delante.
    r.poner32(0xda24, 1 << 10 | 1 << 22);
    for cadena in 0..2 {
        rf_escribir(r, Chip::R8852c, cadena, 0x02, TODO_RF, 0)?;
    }
    // Qué hace cada cadena mientras la antena es del Bluetooth: grupos 0
    // (espectro ensanchado) y 2 (envío).
    let ensanchado = if compartida { 0x5ff } else { 0x5df };
    mascara_de_envio(r, Chip::R8852c, 0, 0, ensanchado)?;
    mascara_de_envio(r, Chip::R8852c, 1, 0, ensanchado)?;
    if compartida {
        mascara_de_envio(r, Chip::R8852c, 0, 2, 0x5ff)?;
    }
    r.e32(0xda44, 0xf0ff_ffff);
    r.poner32(0xda10, 1 | 1 << 1);
    // Ninguna concesión forzada.
    r.e32(0xda48, 0);
    r.comprobar("encender el árbitro de antena con el Bluetooth")
}

/// El árbitro del 8922A: qué hace cada cadena mientras la antena es del
/// Bluetooth, qué tramas del wifi van por delante y las tablas de corte. Las
/// concesiones quedan en manos del hardware.
pub fn iniciar_be(r: &mut Regs<Bus>, rfe: u8, corte: u8) -> Result<(), Fallo> {
    // Con antena compartida el Bluetooth entra por la cadena B.
    let compartida = corte == 0 || rfe == 0 || rfe % 2 == 1;
    for cadena in 0..2u8 {
        phy::rf_escribir(r, cadena, 0xef, TODO_RF, 0x20000)?;
        let envio = if compartida && cadena == 1 { 0x55f } else { 0x5ff };
        // Grupos 0 (espectro ensanchado), 3 (recepción) y 2 (envío).
        for (grupo, valor) in [(0, 0x5ff), (3, 0x5df), (2, envio)] {
            phy::rf_escribir(r, cadena, 0x33, TODO_RF, grupo)?;
            phy::rf_escribir(r, cadena, 0x3f, TODO_RF, valor)?;
        }
        phy::rf_escribir(r, cadena, 0xef, TODO_RF, 0)?;
    }
    // Acuses, balizas, tramas de disparo y nulas con prioridad.
    r.e32(0xe324, 1 << 10 | 1 << 17 | 1 << 22 | 1 << 23);
    r.e32(0xe344, 0xf0ff_ffff);
    r.e32(0xe328, 0xda5a_5a5a);
    r.e32(0xe32c, 0xda5a_5a5a);
    r.e32(0xe350, 0xf0ff_ffff);
    r.comprobar("encender el árbitro de antena con el Bluetooth")
}
