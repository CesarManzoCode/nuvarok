//! La calibración de los convertidores (DACK) del RTL8852BT.

use alloc::format;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, poner, poner_campo, quitar, rf_escribir};
use crate::calibracion::{cargar_medidas, leer_medidas};
use crate::chip::Chip;
use crate::sintonia::convertidores_8852bt;
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8852bt;

fn esperar(r: &mut Regs<Bus>, que: &str, listo: impl Fn(&mut Regs<Bus>) -> bool) -> Result<(), Fallo> {
    let bien = espera::hasta(20_000, || listo(r));
    r.comprobar(que)?;
    if bien {
        Ok(())
    } else {
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("la calibración no terminó: {que}")))
    }
}

/// Fuerza o suelta el reloj de los convertidores de recepción de una cadena
/// (a 960 MHz, el de 80 MHz de ancho).
fn reloj_de_entrada(r: &mut Regs<Bus>, cadena: u32, rfe: u8, forzar: bool) {
    let d = 0x12a0 + cadena * 0x2000;
    quitar(r, d, 1 << 19);
    if forzar {
        poner_campo(r, d, 0x0007_0000, 0x2);
        poner(r, d, 1 << 19);
        convertidores_8852bt(r, cadena, true, rfe);
    }
}

fn reloj_de_salida(r: &mut Regs<Bus>, cadena: u32, forzar: bool) {
    let d = 0x12a0 + cadena * 0x2000;
    quitar(r, d, 1 << 15);
    if forzar {
        // 160 MHz.
        poner_campo(r, d, 0x7000, 0x3);
        poner(r, d, 1 << 15);
    }
}

/// La continua de los convertidores de recepción de una cadena.
fn continua_de_entrada(r: &mut Regs<Bus>, cadena: u32) -> Result<[u32; 2], Fallo> {
    let base = 0xc000 + cadena * 0x100;
    let banco = 0x12b8 + cadena * 0x2000;
    poner(r, banco, 1 << 30);
    quitar(r, 0x032c, 1 << 30);
    quitar(r, 0x032c, 1 << 22);
    poner(r, 0x032c, 1 << 22);
    poner_campo(r, 0x030c, 0x0f00_0000, 0xf);
    espera::pausa_us(100);
    quitar(r, 0x032c, 1 << 16);
    poner(r, base + 0xd4, 1 << 4);
    poner_campo(r, 0x030c, 0x0f00_0000, 0x3);
    poner(r, base + 0xf4, 1 << 11);
    quitar(r, base + 0xf4, 1 << 11);
    espera::pausa_us(1);
    poner_campo(r, base + 0xf4, 0x300, 0x1);
    esperar(r, "la continua de los convertidores de recepción", |r| campo(r, base + 0xfc, 0x1) != 0)?;
    quitar(r, base + 0xd4, 1 << 4);
    poner(r, 0x032c, 1 << 16);
    poner_campo(r, 0x030c, 0x0f00_0000, 0xc);
    poner(r, 0x032c, 1 << 30);
    poner_campo(r, base + 0xf4, 0x300, 0);
    let medido = [campo(r, base + 0xfc, 0x000f_fc00), campo(r, base + 0xfc, 0x3ff)];
    quitar(r, banco, 1 << 30);
    Ok(medido)
}

/// Los convertidores de envío de una cadena.
fn salida(r: &mut Regs<Bus>, cadena: u8) -> Result<(), Fallo> {
    let c = u32::from(cadena);
    let base = 0xc000 + c * 0x100;
    let banco = 0x12b8 + c * 0x2000;
    reloj_de_salida(r, c, true);
    poner(r, banco, 1 << 30);
    poner(r, 0x030c, 1 << 28);
    quitar(r, 0x032c, 1 << 31);
    espera::pausa_us(100);
    poner_campo(r, base + 0x04, 0xfff0_0000, 0x30);
    poner_campo(r, base + 0x24, 0xfff0_0000, 0x30);
    quitar(r, base, 1 << 17);
    poner(r, base, 1 << 17);
    poner(r, base + 0x04, 0x1);
    espera::pausa_us(1);
    esperar(r, "la continua de los convertidores de envío", |r| {
        [(0x40, 1 << 31), (0x64, 1 << 31), (0x5c, 1 << 2), (0x80, 1 << 2)]
            .into_iter()
            .all(|(d, m)| campo(r, base + d, m) != 0)
    })?;
    quitar(r, base + 0x04, 0x1);
    reloj_de_salida(r, c, false);
    poner(r, banco, 1 << 30);
    let medidas = leer_medidas(r, cadena, 0);
    cargar_medidas(r, cadena, &medidas);
    quitar(r, banco, 1 << 30);
    r.comprobar("cargar la calibración de los convertidores de envío")
}

/// La DACK entera, una vez al encender. `rfe` es el tipo de placa.
pub fn dack(r: &mut Regs<Bus>, rfe: u8) -> Result<(), Fallo> {
    // La constante RC del reloj de los convertidores.
    poner(r, 0xc0c4, 1 << 6);
    esperar(r, "la resistencia de los convertidores", |r| campo(r, 0xc0c8, 1 << 3) != 0)?;
    quitar(r, 0xc0c4, 1 << 6);
    poner(r, 0xc094, 1 << 9);
    espera::pausa_us(1);
    quitar(r, 0xc094, 1 << 9);
    let medido = campo(r, 0xc0c8, 0x7c00);
    quitar(r, 0xc0c4, 1 << 9);
    poner_campo(r, 0xc0c4, 0x1f, medido);

    // Sin nada fijado de antes.
    for d in [0xc0f8, 0xc1f8] {
        poner_campo(r, d, 0x3000_0000, 0);
    }
    for d in [0xc210, 0xc224, 0xc238, 0xc24c] {
        quitar(r, d, 0x1);
    }
    for cadena in 0..2 {
        rf_escribir(r, CHIP, cadena, 0x05, TODO_RF, 0)?;
        rf_escribir(r, CHIP, cadena, 0x00, TODO_RF, 0x3_37e1)?;
    }

    for cadena in 0..2 {
        reloj_de_entrada(r, cadena, rfe, true);
    }
    for d in [0xc0f4, 0xc1f4] {
        poner_campo(r, d, 0x30, 0);
    }
    let mut continuas = [[0u32; 2]; 2];
    for (cadena, c) in (0u32..).zip(continuas.iter_mut()) {
        *c = continua_de_entrada(r, cadena)?;
    }
    for cadena in 0..2 {
        reloj_de_entrada(r, cadena, rfe, false);
    }
    for (d, [i, q]) in [0xc0f8, 0xc1f8].into_iter().zip(continuas) {
        poner_campo(r, d, 0x0ffc_0000, i);
        poner_campo(r, d, 0x0003_ff00, q);
        poner_campo(r, d, 0x3000_0000, 0x3);
    }

    for cadena in 0..2 {
        rf_escribir(r, CHIP, cadena, 0x01, TODO_RF, 0)?;
    }
    for cadena in 0..2 {
        salida(r, cadena)?;
    }
    for cadena in 0..2 {
        rf_escribir(r, CHIP, cadena, 0x05, TODO_RF, 1)?;
    }
    Ok(())
}
