//! Las calibraciones del RTL8852A: la constante RC (RCK), la continua de los
//! convertidores (DACK) y la continua de recepción (RXDCK).

use alloc::format;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, escribir, leer, poner, poner_campo, quitar, rf_escribir, rf_leer};
use crate::calibracion::esperar_rf;
use crate::chip::Chip;
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8852a;

fn rf(r: &mut Regs<Bus>, cadena: u8, dir: u32, mascara: u32, valor: u32) -> Result<(), Fallo> {
    rf_escribir(r, CHIP, cadena, dir, mascara, valor)
}

fn esperar_bit(r: &mut Regs<Bus>, dir: u32, bit: u32, que: &str) -> Result<(), Fallo> {
    let bien = espera::hasta(10_000, || leer(r, dir) & bit != 0);
    r.comprobar(que)?;
    if bien {
        Ok(())
    } else {
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("la calibración no terminó: {que}")))
    }
}

pub fn rck(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    for cadena in 0..2 {
        let encendida = rf_leer(r, CHIP, cadena, 0x05, TODO_RF)?;
        rf(r, cadena, 0x05, 0x1, 0)?;
        rf(r, cadena, 0x00, 0xf_0000, 0x3)?;
        rf(r, cadena, 0x1b, TODO_RF, 0x240)?;
        if !esperar_rf(r, CHIP, cadena, (0x1c, 0x8), 100, |v| v != 0)? {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("la calibración RC de la cadena {cadena} no terminó")));
        }
        let medido = rf_leer(r, CHIP, cadena, 0x1b, 0x7c00)?;
        rf(r, cadena, 0x1b, TODO_RF, medido)?;
        rf(r, cadena, 0x1d, 0x3e00, 0x4)?;
        rf(r, cadena, 0xf0, 0x2, 1)?;
        rf(r, cadena, 0xf0, 0x2, 0)?;
        rf(r, cadena, 0x05, TODO_RF, encendida)?;
    }
    Ok(())
}

/// Lo que de cada cadena cambia de sitio: (registros analógicos, banco de los
/// convertidores, medidas de continua).
struct Cadena {
    analogico: u32,
    convertidor: u32,
    continua: u32,
}

const CADENAS: [Cadena; 2] =
    [Cadena { analogico: 0x1200, convertidor: 0x5e00, continua: 0x1e00 }, Cadena { analogico: 0x3200, convertidor: 0x7e00, continua: 0x3e00 }];

/// La continua de los convertidores de recepción: se mide y se vuelve a cargar.
fn continua_de_entrada(r: &mut Regs<Bus>, c: &Cadena) -> Result<(), Fallo> {
    let a = c.analogico;
    for d in [0x12d8, 0x32d8] {
        quitar(r, d, 0x30);
    }
    poner(r, a + 0xb8, 1 << 30);
    quitar(r, 0x032c, 1 << 30);
    quitar(r, 0x032c, 1 << 22);
    poner(r, 0x032c, 1 << 22);
    poner(r, 0x030c, 0x0f00_0000);
    quitar(r, 0x032c, 1 << 16);
    poner(r, a + 0xdc, 0x2);
    poner_campo(r, 0x030c, 0x0f00_0000, 0x3);

    poner(r, a + 0xd8, 0xc0);
    poner(r, a + 0xd8, 1 << 11);
    quitar(r, a + 0xd8, 1 << 11);
    espera::pausa_us(1);
    poner_campo(r, a + 0xd8, 0x300, 0x1);
    esperar_bit(r, c.continua, 0x1, "la continua de los convertidores de recepción")?;

    quitar(r, a + 0xdc, 0x2);
    poner(r, 0x032c, 1 << 16);
    poner_campo(r, 0x030c, 0x0f00_0000, 0xc);
    poner(r, 0x032c, 1 << 30);
    quitar(r, a + 0xb8, 1 << 30);

    quitar(r, a + 0xd8, 0x300);
    let i = campo(r, c.continua, 0x000f_fc00);
    let q = campo(r, c.continua, 0x3ff);
    poner_campo(r, a + 0xd4, 0x03ff_0000, i);
    poner_campo(r, a + 0xd8, 0xf, q >> 6);
    poner_campo(r, a + 0xd4, 0xfc00_0000, q & 0x3f);
    poner(r, a + 0xd8, 0x30);
    r.comprobar("cargar la continua de recepción")
}

/// Los convertidores de envío de una cadena: por cada componente (I en la base
/// y Q 0x50 más arriba), dieciséis correcciones, un sesgo y la continua.
fn salida(r: &mut Regs<Bus>, c: &Cadena) -> Result<(), Fallo> {
    let (a, p) = (c.analogico, c.convertidor);
    let mitades = [p, p + 0x50];
    for m in mitades {
        poner(r, m, 1 << 3);
        quitar(r, m + 0x10, 1 << 31);
    }
    poner(r, a + 0xa0, 1 << 15);
    poner_campo(r, a + 0xa0, 0x7000, 0x3);
    poner(r, a + 0xb8, 1 << 30);
    poner(r, 0x030c, 1 << 28);
    quitar(r, 0x032c, 1 << 31);
    poner(r, a + 0xe0, 1 << 16);
    poner(r, a + 0xe4, 0x0c00_0000);
    for m in mitades {
        poner_campo(r, m, 0x03ff_0000, 0x30);
        quitar(r, m, 0x0c00_0000);
        quitar(r, m + 0x0c, 1 << 3);
    }
    for m in mitades {
        poner(r, m + 0x0c, 1);
    }
    espera::pausa_us(1);
    for m in mitades {
        esperar_bit(r, m + 0x28, 1 << 15, "la continua de los convertidores de envío")?;
    }
    quitar(r, a + 0xe4, 0x0c00_0000);
    for m in mitades {
        poner(r, m + 0x0c, 1 << 3);
    }
    espera::pausa_us(1);
    for m in mitades {
        esperar_bit(r, m + 0x48, 1 << 17, "la continua de salida de los convertidores")?;
    }
    for m in mitades {
        quitar(r, m + 0x0c, 1);
    }
    quitar(r, a + 0xe0, 1 << 16);
    quitar(r, a + 0xa0, 1 << 15);
    poner(r, a + 0xa0, 0x7000);

    // Se lee lo medido y se fija, para que valga sin volver a calibrar.
    for m in mitades {
        poner(r, m, 1 << 3);
    }
    poner(r, a + 0xb8, 1 << 30);
    let mut bits = [[0u8; 16]; 2];
    for i in 0..16 {
        for (m, medidos) in mitades.into_iter().zip(bits.iter_mut()) {
            poner_campo(r, m, 0xf000_0000, i as u32);
            medidos[i] = campo(r, m + 0x44, 0xff00) as u8;
        }
    }
    for (componente, (m, medidos)) in mitades.into_iter().zip(bits.iter()).enumerate() {
        let sesgo = campo(r, m + 0x30, 0x003f_f000);
        let continua = (campo(r, m + 0x48, 0xff00) as u8).wrapping_sub(8);
        let destino = p + componente as u32 * 0x50;
        // Los grupos van del más alto al más bajo.
        for (grupo, cuatro) in medidos.chunks_exact(4).rev().enumerate() {
            let v = u32::from_le_bytes([cuatro[0], cuatro[1], cuatro[2], cuatro[3]]);
            escribir(r, destino + 0x14 + 4 * grupo as u32, v);
        }
        escribir(r, destino + 0x24, sesgo << 22 | u32::from(continua) << 14);
    }
    for m in mitades {
        poner(r, m, 1 << 3);
    }
    for m in mitades {
        poner(r, m + 0x10, 1 << 31);
    }
    for m in mitades {
        quitar(r, m, 1 << 3);
    }
    quitar(r, a + 0xb8, 1 << 30);
    r.comprobar("cargar la calibración de los convertidores de envío")
}

/// La DACK entera, una vez al encender.
pub fn dack(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    let modo = [rf_leer(r, CHIP, 0, 0x00, TODO_RF)?, rf_leer(r, CHIP, 1, 0x00, TODO_RF)?];
    for c in &CADENAS {
        for (d, bit) in [(c.analogico + 0xec, 1 << 15), (c.convertidor, 1)] {
            quitar(r, d, bit);
            poner(r, d, bit);
        }
    }
    for cadena in 0..2 {
        rf(r, cadena, 0x05, 0x1, 0)?;
        rf(r, cadena, 0x00, TODO_RF, 0x3_0001)?;
    }
    for c in &CADENAS {
        continua_de_entrada(r, c)?;
    }
    for cadena in 0..2 {
        rf(r, cadena, 0x00, TODO_RF, 0x4_0001)?;
        rf(r, cadena, 0x01, TODO_RF, 0)?;
    }
    for c in &CADENAS {
        salida(r, c)?;
    }
    for (cadena, v) in (0u8..).zip(modo) {
        rf(r, cadena, 0x00, TODO_RF, v)?;
        rf(r, cadena, 0x05, 0x1, 1)?;
    }
    Ok(())
}

/// La continua de recepción de las dos cadenas, en cada canal, medida a través
/// de los convertidores.
pub fn continua_de_recepcion(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    for cadena in 0..2 {
        if !esperar_rf(r, CHIP, cadena, (0x00, 0xf_0000), 5_000, |v| v != 2)? {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("la cadena {cadena} no volvió a recibir")));
        }
    }
    for (cadena, c) in (0u8..).zip(&CADENAS) {
        let a = c.analogico;
        let encendida = rf_leer(r, CHIP, cadena, 0x05, TODO_RF)?;
        let fino = rf_leer(r, CHIP, cadena, 0x92, 0x2)?;
        rf(r, cadena, 0x05, 0x1, 0)?;
        rf(r, cadena, 0x92, 0x2, 0)?;
        rf(r, cadena, 0x00, 0xf_0000, 0x3)?;

        let reloj = leer(r, a + 0xa0);
        poner(r, a + 0xb8, 1 << 30);
        poner(r, a + 0xa0, 1 << 19);
        poner_campo(r, a + 0xa0, 0x0007_0000, 0x3);
        poner(r, a + 0xd8, 0x30);
        poner_campo(r, a + 0xd8, 0xc0, 0x3);
        poner_campo(r, 0x030c, 0x0f00_0000, 0x3);
        quitar(r, 0x032c, 1 << 30);
        quitar(r, 0x032c, 1 << 22);
        poner(r, 0x032c, 1 << 22);
        poner_campo(r, 0x032c, 0x0007_0000, 0x1);

        rf(r, cadena, 0x94, 0xfc, 0x3f)?;
        rf(r, cadena, 0x93, 0x8, 1)?;
        rf(r, cadena, 0x92, 0x1, 0)?;
        rf(r, cadena, 0x92, 0x1, 1)?;
        espera::pausa_us(600);
        rf(r, cadena, 0x92, 0x1, 0)?;

        quitar(r, a + 0xb8, 1 << 30);
        escribir(r, a + 0xa0, reloj);
        rf(r, cadena, 0x92, 0x2, fino)?;
        rf(r, cadena, 0x05, TODO_RF, encendida)?;
    }
    r.comprobar("calibrar la continua de recepción de la radio")
}
