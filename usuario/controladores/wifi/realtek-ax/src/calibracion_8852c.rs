//! Las calibraciones cortas del RTL8852C: la constante RC del filtro (RCK), la
//! continua de los convertidores (DACK) al encender y la continua de la
//! recepción de la radio (RXDCK) en cada canal.

use alloc::format;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, escribir, poner, poner_campo, quitar, rf_escribir, rf_leer};
use crate::calibracion::esperar_rf;
use crate::chip::Chip;
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8852c;

fn esperar(r: &mut Regs<Bus>, que: &str, listo: impl Fn(&mut Regs<Bus>) -> bool) -> Result<(), Fallo> {
    let bien = espera::hasta(10_000, || listo(r));
    r.comprobar(que)?;
    if bien {
        Ok(())
    } else {
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("la calibración no terminó: {que}")))
    }
}

/// Ajusta la constante RC de cada cadena.
fn rck(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    for cadena in 0..2 {
        rf_escribir(r, CHIP, cadena, 0x05, 0x1, 0)?;
        rf_escribir(r, CHIP, cadena, 0x00, 0xf_0000, 0x3)?;
        rf_escribir(r, CHIP, cadena, 0x1b, TODO_RF, 0x240)?;
        if !esperar_rf(r, CHIP, cadena, (0x1c, 0x8), 40, |v| v != 0)? {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("la calibración RC de la cadena {cadena} no terminó")));
        }
        let medido = rf_leer(r, CHIP, cadena, 0x1b, 0x7c00)?;
        rf_escribir(r, CHIP, cadena, 0x1b, TODO_RF, medido)?;
    }
    Ok(())
}

/// La constante de continua del reloj de los convertidores.
fn drck(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    poner(r, 0xc0c4, 1 << 6);
    esperar(r, "la resistencia de los convertidores", |r| campo(r, 0xc0c8, 1 << 3) != 0)?;
    quitar(r, 0xc0c4, 1 << 6);
    poner(r, 0xc094, 1 << 9);
    espera::pausa_us(1);
    quitar(r, 0xc094, 1 << 9);
    let medido = campo(r, 0xc0c8, 0x000f_8000);
    quitar(r, 0xc0c4, 1 << 9);
    poner_campo(r, 0xc0c4, 0x1f, medido);
    Ok(())
}

/// La continua de los convertidores de recepción: el chip la mide y se le
/// vuelve a cargar fija.
fn addck(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    for base in [0xc000u32, 0xc100] {
        let control = base + 0xf4;
        poner(r, control, 1 << 2);
        poner(r, control, 1 << 4);
        quitar(r, control, 1 << 4);
        espera::pausa_us(1);
        poner_campo(r, control, 0x300, 1);
        esperar(r, "la continua de los convertidores de recepción", |r| campo(r, base + 0xfc, 1) != 0)?;
        quitar(r, control, 1 << 2);
    }
    for base in [0xc000u32, 0xc100] {
        poner_campo(r, base + 0xf4, 0x300, 0);
        let i = campo(r, base + 0xfc, 0x000f_fc00);
        let q = campo(r, base + 0xfc, 0x3ff);
        poner_campo(r, base + 0xf8, 0x0ffc_0000, i);
        poner_campo(r, base + 0xf8, 0x0003_ff00, q);
        poner_campo(r, base + 0xf8, 0x3000_0000, 0x3);
    }
    Ok(())
}

/// Los convertidores de envío de una cadena: el chip los mide por mitades y lo
/// medido se le deja fijo.
fn salida(r: &mut Regs<Bus>, cadena: u8) -> Result<(), Fallo> {
    let c = u32::from(cadena);
    let base = 0xc000 + c * 0x100;
    let banco = 0x12b8 + c * 0x2000;
    let reloj = 0x12a0 + c * 0x2000;
    // Los convertidores a 160 MHz mientras se miden.
    quitar(r, reloj, 1 << 15);
    poner_campo(r, reloj, 0x7000, 0x3);
    poner(r, reloj, 1 << 15);
    poner(r, banco, 1 << 30);
    poner(r, 0x030c, 1 << 28);
    quitar(r, 0x032c, 1 << 31);
    poner_campo(r, base + 0x04, 0xfff0_0000, 0x30);
    poner_campo(r, base + 0x24, 0xfff0_0000, 0x30);
    quitar(r, base, 1 << 17);
    poner(r, base, 1 << 17);
    poner(r, base + 0x04, 1);
    let avisos = [(0x40, 1 << 31), (0x64, 1 << 31), (0x5c, 1 << 2), (0x80, 1 << 2)];
    let hecho = esperar(r, "la continua de los convertidores de envío", |r| {
        avisos.into_iter().all(|(d, m)| campo(r, base + d, m) != 0)
    });
    quitar(r, base + 0x04, 1);
    quitar(r, reloj, 1 << 15);
    hecho?;

    // Lo medido: dieciséis correcciones, el sesgo y la continua de I y de Q.
    poner(r, banco, 1 << 30);
    for (componente, (indice, leido, sesgo, continua)) in
        [(0x00, 0x5c, 0x48, 0x60), (0x20, 0x80, 0x6c, 0x84)].into_iter().enumerate()
    {
        let mut bits = [0u8; 16];
        for (i, v) in bits.iter_mut().enumerate() {
            poner_campo(r, base + indice, 0x1e, i as u32);
            *v = campo(r, base + leido, 0xff00_0000) as u8;
        }
        let sesgo = campo(r, base + sesgo, 0xffc);
        let continua = campo(r, base + continua, 0xff00_0000);
        let desfase = componente as u32 * 0x14 + c * 0x28;
        for d in [0xc004, 0xc024, 0xc104, 0xc124] {
            poner(r, d, 1 << 17);
        }
        for (grupo, cuatro) in bits.chunks_exact(4).rev().enumerate() {
            let v = u32::from_le_bytes([cuatro[0], cuatro[1], cuatro[2], cuatro[3]]);
            escribir(r, 0xc200 + desfase + 4 * grupo as u32, v);
        }
        escribir(r, 0xc210 + desfase, sesgo << 22 | continua << 14);
        poner(r, 0xc210 + desfase, 1);
    }
    quitar(r, banco, 1 << 30);
    r.comprobar("cargar la calibración de los convertidores de envío")
}

/// La DACK entera, una vez al encender.
fn dack(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    let modo = [rf_leer(r, CHIP, 0, 0x00, TODO_RF)?, rf_leer(r, CHIP, 1, 0x00, TODO_RF)?];
    drck(r)?;
    for cadena in 0..2 {
        rf_escribir(r, CHIP, cadena, 0x05, 0x1, 0)?;
        rf_escribir(r, CHIP, cadena, 0x00, TODO_RF, 0x3_37e1)?;
    }
    addck(r)?;
    for cadena in 0..2 {
        rf_escribir(r, CHIP, cadena, 0x01, TODO_RF, 0)?;
    }
    for cadena in 0..2 {
        salida(r, cadena)?;
    }
    for (cadena, v) in (0u8..).zip(modo) {
        rf_escribir(r, CHIP, cadena, 0x00, TODO_RF, v)?;
        rf_escribir(r, CHIP, cadena, 0x05, 0x1, 1)?;
    }
    Ok(())
}

/// Dispara la medida de la radio y espera a que termine.
fn medir(r: &mut Regs<Bus>, cadena: u8) -> Result<(), Fallo> {
    rf_escribir(r, CHIP, cadena, 0x92, 0x1, 0)?;
    rf_escribir(r, CHIP, cadena, 0x92, 0x1, 1)?;
    let hecho = esperar_rf(r, CHIP, cadena, (0x93, 0x20), 4_000, |v| v != 0)?;
    rf_escribir(r, CHIP, cadena, 0x92, 0x1, 0)?;
    if hecho {
        Ok(())
    } else {
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("la continua de la radio de la cadena {cadena} no terminó")))
    }
}

/// Lo que quedó corregido en una entrada de ganancia: (I, Q).
fn corregido(r: &mut Regs<Bus>, cadena: u8, entrada: u32) -> Result<(u8, u8), Fallo> {
    rf_escribir(r, CHIP, cadena, 0x00, 0x7c00, entrada)?;
    let i = rf_leer(r, CHIP, cadena, 0x92, 0xfe00)? as u8;
    let q = rf_leer(r, CHIP, cadena, 0x93, 0xfe00)? as u8;
    Ok((i, q))
}

/// Cada entrada de ganancia se compara con su referencia; la que se aparta se
/// reescribe con el valor de la referencia.
fn reparar(r: &mut Regs<Bus>, cadena: u8) -> Result<(), Fallo> {
    for (referencia, entrada) in [(0x00u32, 0x0cu32), (0x10, 0x1c)] {
        for impar in 0..2 {
            let buena = corregido(r, cadena, referencia + impar)?;
            let medida = corregido(r, cadena, entrada + impar)?;
            let (lejos_i, lejos_q) = (buena.0.abs_diff(medida.0), buena.1.abs_diff(medida.1));
            if lejos_i < 10 && lejos_q <= 10 {
                continue;
            }
            let i = if lejos_i > 10 { buena.0 } else { medida.0 };
            let q = if lejos_q > 10 { buena.1 } else { medida.1 };
            // Siete bits medidos, seis que se guardan.
            let valor = u32::from(q >> 1) << 6 | u32::from(i >> 1);
            for (d, mascara, v) in [
                (0xec, 0x8_0000, 1),
                (0xf0, 0x1_0000, 1),
                (0x92, 0x2, 1),
                (0x33, 0xff, entrada + impar),
                (0x3f, TODO_RF, valor),
                (0x3f, TODO_RF, valor),
                (0x92, 0x2, 0),
                (0xf0, 0x1_0000, 0),
                (0xec, 0x8_0000, 0),
            ] {
                rf_escribir(r, CHIP, cadena, d, mascara, v)?;
            }
        }
    }
    Ok(())
}

/// Mide la continua de recepción de una cadena, repitiendo con la corriente que
/// el chip pida.
pub(crate) fn continua_de_cadena(r: &mut Regs<Bus>, cadena: u8) -> Result<(), Fallo> {
    rf_escribir(r, CHIP, cadena, 0x93, 0xf, 0)?;
    medir(r, cadena)?;
    if rf_leer(r, CHIP, cadena, 0x95, 0x8)? != 0 {
        // El chip dice con qué corriente repetir la medida.
        let corriente = rf_leer(r, CHIP, cadena, 0x92, 0xe0)?;
        if corriente > 1 {
            rf_escribir(r, CHIP, cadena, 0x8f, 0xe00, corriente)?;
            medir(r, cadena)?;
            rf_escribir(r, CHIP, cadena, 0x8f, 0xe00, 1)?;
        }
    }
    Ok(())
}

/// La continua de la recepción de la radio, en cada canal.
pub fn continua_de_recepcion(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    for cadena in 0..2 {
        let encendida = rf_leer(r, CHIP, cadena, 0x05, TODO_RF)?;
        rf_escribir(r, CHIP, cadena, 0x05, 0x1, 0)?;
        rf_escribir(r, CHIP, cadena, 0x00, 0xf_0000, 0x3)?;
        rf_escribir(r, CHIP, cadena, 0x00, 0x2, 0)?;
        continua_de_cadena(r, cadena)?;
        reparar(r, cadena)?;
        rf_escribir(r, CHIP, cadena, 0x05, TODO_RF, encendida)?;
    }
    r.comprobar("calibrar la continua de recepción de la radio")
}

/// Las que se hacen una vez al encender.
pub fn al_encender(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    rck(r)?;
    dack(r)
}
