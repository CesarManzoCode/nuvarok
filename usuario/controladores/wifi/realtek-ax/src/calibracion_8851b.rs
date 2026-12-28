//! Las calibraciones del RTL8851B, de una sola cadena: el ajuste de la parte
//! analógica del sintetizador (AACK), la continua de los convertidores (DACK) y
//! la continua de recepción (RXDCK).

use alloc::format;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, poner, poner_campo, quitar, rf_escribir, rf_leer};
use crate::calibracion::esperar_rf;
use crate::chip::Chip;
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8851b;

fn rf(r: &mut Regs<Bus>, dir: u32, mascara: u32, valor: u32) -> Result<(), Fallo> {
    rf_escribir(r, CHIP, 0, dir, mascara, valor)
}

/// Espera a que un registro de la banda base cumpla `listo`.
fn esperar(r: &mut Regs<Bus>, que: &str, listo: impl Fn(&mut Regs<Bus>) -> bool) -> Result<(), Fallo> {
    let bien = espera::hasta(10_000, || listo(r));
    r.comprobar(que)?;
    if bien {
        Ok(())
    } else {
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("la calibración no terminó: {que}")))
    }
}

/// Ajusta las corrientes del oscilador; si alguna queda en cero se repite.
pub fn aack(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    let encendida = rf_leer(r, CHIP, 0, 0x05, TODO_RF)?;
    let enganche = rf_leer(r, CHIP, 0, 0xd3, TODO_RF)?;
    rf(r, 0x00, 0xf_0000, 0x3)?;
    rf(r, 0x05, TODO_RF, 0)?;
    rf(r, 0xd3, 0x10, 0)?;
    let mut terminado = false;
    for _ in 0..4 {
        rf(r, 0xca, TODO_RF, 0x8201e)?;
        rf(r, 0xca, TODO_RF, 0x8201f)?;
        espera::pausa_us(100);
        terminado = esperar_rf(r, CHIP, 0, (0xd0, 1 << 16), 1_000, |v| v != 0)?;
        rf(r, 0xb3, 0x80, 1)?;
        let mut todas = true;
        for i in 0..4 {
            rf(r, 0xb2, 0x300, i)?;
            todas &= rf_leer(r, CHIP, 0, 0xc9, 0x1f)? != 0;
        }
        rf(r, 0xb3, 0x80, 0)?;
        if todas {
            break;
        }
    }
    rf(r, 0x05, TODO_RF, encendida)?;
    rf(r, 0xd3, TODO_RF, enganche)?;
    if !terminado {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "el ajuste del oscilador de la radio no terminó"));
    }
    Ok(())
}

/// La constante RC del reloj de los convertidores.
fn reloj(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    poner(r, 0xc0c4, 1 << 9);
    poner(r, 0xc0c4, 1 << 6);
    esperar(r, "la resistencia de los convertidores", |r| campo(r, 0xc0c8, 1 << 3) != 0)?;
    quitar(r, 0xc0c4, 1 << 6);
    poner(r, 0xc094, 1 << 9);
    espera::pausa_us(1);
    quitar(r, 0xc094, 1 << 9);
    let medido = campo(r, 0xc0c8, 0x7c00);
    quitar(r, 0xc0c4, 1 << 9);
    poner_campo(r, 0xc0c4, 0x1f, medido);
    Ok(())
}

/// La continua de los convertidores de recepción: se mide y se vuelve a cargar.
fn continua_de_entrada(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    poner(r, 0xc0f4, 1 << 2);
    poner(r, 0xc0f4, 1 << 4);
    quitar(r, 0xc0f4, 1 << 4);
    espera::pausa_us(1);
    poner_campo(r, 0xc0f4, 0x300, 0x1);
    esperar(r, "la continua de los convertidores de recepción", |r| campo(r, 0xc0fc, 0x1) != 0)?;
    quitar(r, 0xc0f4, 1 << 2);
    poner_campo(r, 0xc0f4, 0x300, 0);
    let i = campo(r, 0xc0fc, 0x000f_fc00);
    let q = campo(r, 0xc0fc, 0x3ff);
    poner_campo(r, 0xc0f8, 0x0ffc_0000, i);
    poner_campo(r, 0xc0f8, 0x0003_ff00, q);
    poner_campo(r, 0xc0f8, 0x3000_0000, 0x3);
    r.comprobar("cargar la continua de recepción")
}

/// Lo que se mide de los convertidores de envío: por cada componente (I y Q),
/// dieciséis correcciones de sus bits altos y su continua.
fn leer_medidas(r: &mut Regs<Bus>) -> ([[u8; 16]; 2], [u32; 2], [u8; 2]) {
    let mut bits = [[0u8; 16]; 2];
    poner(r, 0x12b8, 1 << 30);
    for i in 0..16 {
        poner_campo(r, 0xc000, 0x1e, i as u32);
        bits[0][i] = campo(r, 0xc05c, 0xff00_0000) as u8;
        poner_campo(r, 0xc020, 0x1e, i as u32);
        bits[1][i] = campo(r, 0xc080, 0xff00_0000) as u8;
    }
    let sesgo = [campo(r, 0xc048, 0xffc), campo(r, 0xc06c, 0xffc)];
    let continua = [0xc060, 0xc084].map(|d| (campo(r, d, 0xff00_0000) as u8).wrapping_add(24));
    (bits, sesgo, continua)
}

/// Fija lo medido, para que el convertidor lo use sin volver a calibrarse.
fn cargar_medidas(r: &mut Regs<Bus>, (bits, sesgo, continua): ([[u8; 16]; 2], [u32; 2], [u8; 2])) {
    for (componente, medidos) in bits.iter().enumerate() {
        let desfase = componente as u32 * 0x14;
        poner(r, 0xc004, 1 << 17);
        poner(r, 0xc024, 1 << 17);
        // Los grupos van del más alto al más bajo.
        for (grupo, cuatro) in medidos.chunks_exact(4).rev().enumerate() {
            let v = u32::from_le_bytes([cuatro[0], cuatro[1], cuatro[2], cuatro[3]]);
            crate::banda_base::escribir(r, 0xc200 + desfase + 4 * grupo as u32, v);
        }
        let v = sesgo[componente] << 22 | u32::from(continua[componente]) << 14;
        crate::banda_base::escribir(r, 0xc210 + desfase, v);
        poner(r, 0xc210 + desfase, 0x1);
    }
    quitar(r, 0x12b8, 1 << 30);
}

/// Los convertidores de envío.
fn salida(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    poner(r, 0x12a0, 1 << 15);
    poner_campo(r, 0x12a0, 0x7000, 0x3);
    poner(r, 0x12b8, 1 << 30);
    poner(r, 0x030c, 1 << 28);
    quitar(r, 0x032c, 1 << 31);
    quitar(r, 0xc000, 1 << 17);
    poner(r, 0xc000, 1 << 17);
    poner(r, 0xc004, 0x1);
    esperar(r, "la continua de los convertidores de envío", |r| {
        [(0xc040, 1 << 31), (0xc064, 1 << 31), (0xc05c, 1 << 2), (0xc080, 1 << 2)]
            .into_iter()
            .all(|(d, m)| campo(r, d, m) != 0)
    })?;
    quitar(r, 0xc004, 0x1);
    quitar(r, 0x12a0, 1 << 15);
    poner_campo(r, 0x12a0, 0x7000, 0x7);
    let medidas = leer_medidas(r);
    cargar_medidas(r, medidas);
    r.comprobar("cargar la calibración de los convertidores de envío")
}

/// La continua de salida de los convertidores, que se compensa a mano con lo
/// que se lee de ella.
fn continua_de_salida(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    for (d, mascara, v) in [
        (0xc210, 0x003f_c000, 0x80),
        (0xc224, 0x003f_c000, 0x80),
        (0xc0f8, 0x3000_0000, 0x3),
        (0x12b8, 1 << 30, 0x1),
        (0x030c, 0x1f00_0000, 0x1f),
        (0x032c, 0xc000_0000, 0x0),
        (0x032c, 1 << 22, 0x0),
        (0x032c, 1 << 22, 0x1),
        (0x032c, 1 << 16, 0x0),
        (0x032c, 1 << 20, 0x1),
        (0x030c, 0x0f00_0000, 0x3),
        (0xc0f4, 1 << 2, 0x0),
        (0xc0f4, 1 << 4, 0x0),
        (0xc0f4, 1 << 11, 0x1),
        (0xc0f4, 1 << 11, 0x0),
    ] {
        poner_campo(r, d, mascara, v);
    }
    espera::pausa_us(1);
    poner_campo(r, 0xc0f4, 0x300, 0x1);
    esperar(r, "la continua de salida de los convertidores", |r| campo(r, 0xc0fc, 0x1) != 0)?;
    // Doce bits con signo por componente.
    let mut ajuste = [0u32; 2];
    for (componente, a) in (0u32..).zip(ajuste.iter_mut()) {
        poner_campo(r, 0xc0f4, 1 << 10, componente);
        let leido = ((campo(r, 0xc0fc, 0xfff0) as i32) << 20) >> 20;
        *a = (0x80 - leido * 6) as u32 & 0xff;
    }
    poner_campo(r, 0xc210, 0x003f_c000, ajuste[0]);
    poner_campo(r, 0xc224, 0x003f_c000, ajuste[1]);
    for (d, mascara, v) in [
        (0x032c, 1 << 16, 0x1),
        (0x032c, 1 << 20, 0x0),
        (0x030c, 0x1f00_0000, 0xc),
        (0x032c, 0xc000_0000, 0x1),
        (0x12b8, 1 << 30, 0x0),
    ] {
        poner_campo(r, d, mascara, v);
    }
    r.comprobar("compensar la continua de salida")
}

/// La DACK entera, una vez al encender.
pub fn dack(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    reloj(r)?;
    poner_campo(r, 0xc0f8, 0x3000_0000, 0);
    quitar(r, 0xc210, 0x1);
    quitar(r, 0xc224, 0x1);
    rf(r, 0x00, TODO_RF, 0x3_37e1)?;
    rf(r, 0x05, 0x1, 0)?;
    continua_de_entrada(r)?;
    rf(r, 0x00, TODO_RF, 0x4_0001)?;
    salida(r)?;
    continua_de_salida(r)?;
    rf(r, 0x05, 0x1, 1)
}

/// La continua de recepción, en cada canal. El resultado se copia a la tabla
/// del modo de recepción.
pub fn continua_de_recepcion(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    if !esperar_rf(r, CHIP, 0, (0x00, 0xf_0000), 5_000, |v| v != 2)? {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "la radio no volvió a recibir"));
    }
    let encendida = rf_leer(r, CHIP, 0, 0x05, TODO_RF)?;
    rf(r, 0x05, 0x1, 0)?;
    rf(r, 0x00, 0xf_0000, 0x3)?;
    rf(r, 0x92, 0x1, 0)?;
    rf(r, 0x92, 0x1, 1)?;
    let terminada = esperar_rf(r, CHIP, 0, (0x92, 0x100), 2_000, |v| v != 0)?;
    rf(r, 0x92, 0x1, 0)?;
    if terminada {
        let i = rf_leer(r, CHIP, 0, 0x92, 0xf_0000)?;
        let q = rf_leer(r, CHIP, 0, 0x93, 0xf_0000)?;
        rf(r, 0xee, 0x40, 1)?;
        rf(r, 0x33, TODO_RF, 0x3)?;
        rf(r, 0x3f, TODO_RF, q << 4 | i)?;
        rf(r, 0xee, 0x40, 0)?;
    }
    rf(r, 0x05, TODO_RF, encendida)?;
    if !terminada {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "la continua de recepción de la radio no terminó"));
    }
    r.comprobar("calibrar la continua de recepción de la radio")
}
