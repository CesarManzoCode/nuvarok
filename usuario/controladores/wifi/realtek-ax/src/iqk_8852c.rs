//! Calibración de fase y cuadratura (IQK) del 8852C, en cada canal y por
//! cadena: la fuga del oscilador local (gruesa y fina), el envío en tres
//! potencias y la recepción en cuatro ganancias, con el secuenciador de la
//! banda base (NCTL).

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, escribir, leer, poner_campo, rf_escribir, rf_leer};
use crate::chip::Chip;
use crate::iqk_8852b::Cadena;
use crate::sintonia::Sintonia;
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8852c;
const TODO: u32 = 0xffff_ffff;

const DE_BANDA: [u32; 8] = [0x8120, 0xc0d4, 0xc0d8, 0xc0e8, 0x8220, 0xc1d4, 0xc1d8, 0xc1e8];
const DE_RADIO: [u32; 7] = [0xdf, 0x5f, 0x8f, 0x97, 0xa3, 0x05, 0x10005];

/// La corrección que no corrige nada y la que queda si la medida no terminó.
const SIN_CORRECCION: u32 = 0x4000_0000;
const DESCARTADA: u32 = 0x4000_0002;

/// Las medidas de la fuga y de cada grupo, por banda (2,4, 5 y 6 GHz).
struct Banda {
    /// Envío: rango de seguimiento y ganancia de banda base de cada grupo.
    seguimiento: [u32; 3],
    ganancia_tx: [u32; 3],
    /// Recepción: ganancia de la radio y atenuador de cada grupo.
    ganancia_rx: [u32; 4],
    atenuador: [u32; 4],
}

const BANDAS: [Banda; 3] = [
    Banda {
        seguimiento: [5, 6, 6],
        ganancia_tx: [0x0e, 0x0a, 0x0e],
        ganancia_rx: [0x252, 0x26c, 0x350, 0x360],
        atenuador: [0x00, 0x07, 0x00, 0x03],
    },
    Banda {
        seguimiento: [5, 6, 7],
        ganancia_tx: [0x12, 0x09, 0x0e],
        ganancia_rx: [0x190, 0x198, 0x310, 0x318],
        atenuador: [0; 4],
    },
    Banda {
        seguimiento: [6, 7, 7],
        ganancia_tx: [0x12, 0x09, 0x0e],
        ganancia_rx: [0x190, 0x196, 0x290, 0x316],
        atenuador: [0; 4],
    },
];

/// La frecuencia del reloj de los convertidores de recepción.
#[derive(Clone, Copy)]
pub(crate) enum RelojAdc {
    Mhz480,
    Mhz960,
    Mhz1920,
}

pub(crate) fn reloj_de_envio(r: &mut Regs<Bus>, cadena: u32) {
    let d = 0x12a0 + (cadena << 13);
    poner_campo(r, d, 1 << 15, 0);
    poner_campo(r, d, 0x7000, 7);
    poner_campo(r, d, 1 << 15, 1);
}

pub(crate) fn reloj_de_recepcion(r: &mut Regs<Bus>, cadena: u32, reloj: RelojAdc) {
    // (código, control, activar, anchura 0, anchura 1, divisor, modo).
    let (codigo, control, activar, bw0, bw1, divisor, modo) = match reloj {
        RelojAdc::Mhz480 => (1, 8, 2, 3, 0xf, 0, 9),
        RelojAdc::Mhz960 => (2, 8, 2, 2, 8, 0, 9),
        RelojAdc::Mhz1920 => (3, 8, 0, 2, 4, 6, 9),
    };
    let d = 0x12a0 + (cadena << 13);
    poner_campo(r, d, 1 << 19, 0);
    poner_campo(r, d, 0x0007_0000, codigo);
    poner_campo(r, d, 1 << 19, 1);
    let base = cadena << 8;
    poner_campo(r, 0xc0d4 + base, 0x0000_0780, control);
    poner_campo(r, 0xc0d4 + base, 0x0000_7800, activar);
    poner_campo(r, 0xc0d4 + base, 0x0c00_0000, bw0);
    poner_campo(r, 0xc0d8 + base, 0x0000_01e0, bw1);
    poner_campo(r, 0xc0c4 + base, 0x003e_0000, divisor);
    poner_campo(r, 0xc0e8 + base, 0xffff_0000, modo);
}

fn preparar(r: &mut Regs<Bus>, n: u8) -> Result<(), Fallo> {
    let cadena = u32::from(n);
    let propio = cadena << 13;
    rf_escribir(r, CHIP, n, 0x10005, 1, 0)?;
    for (bit, v) in [(16, 1), (20, 0), (24, 1), (28, 0)] {
        poner_campo(r, 0x20fc, 1 << (bit + cadena), v);
    }
    let agc = if n == 0 { 0x4730 } else { 0x4a9c };
    poner_campo(r, agc, 1 << 31, 0);
    escribir(r, 0x5670 | propio, 0xf801_fffd);
    poner_campo(r, 0x5670 | propio, 1 << 14, 1);
    poner_campo(r, 0x5670 | propio, 1 << 31, 1);
    reloj_de_envio(r, cadena);
    poner_campo(r, 0x5670 | propio, 1 << 13, 1);
    reloj_de_recepcion(r, cadena, RelojAdc::Mhz1920);
    poner_campo(r, 0x5670 | propio, 0x6000_0000, 2);
    poner_campo(r, 0x12b8 | propio, 1 << 30, 1);
    for v in [0x1f, 0x13] {
        poner_campo(r, 0x030c, 0xff00_0000, v);
    }
    for v in [0x0001, 0x0041] {
        poner_campo(r, 0x032c, 0xffff_0000, v);
    }
    for bit in [20, 28] {
        poner_campo(r, 0x20fc, 1 << (bit + cadena), 1);
    }
    Ok(())
}

/// Devuelve la parte analógica y el AGC a su estado de funcionamiento.
fn devolver(r: &mut Regs<Bus>, n: u8) -> Result<(), Fallo> {
    let cadena = u32::from(n);
    let propio = cadena << 13;
    poner_campo(r, 0x12b8 + propio, 1 << 30, 0);
    for (bit, v) in [(16, 1), (20, 0), (24, 1), (28, 0)] {
        poner_campo(r, 0x20fc, 1 << (bit + cadena), v);
    }
    escribir(r, 0x5670 + propio, 0);
    poner_campo(r, 0x12a0 + propio, 0x000f_f000, 0);
    for bit in [16, 24] {
        poner_campo(r, 0x20fc, 1 << (bit + cadena), 0);
    }
    rf_escribir(r, CHIP, n, 0x10005, 1, 1)?;
    let agc = if n == 0 { 0x4730 } else { 0x4a9c };
    poner_campo(r, agc, 1 << 31, 1);
    Ok(())
}

/// Las órdenes del secuenciador.
#[derive(Clone, Copy)]
enum Medida {
    FugaGruesa,
    FugaFina,
    FugaAmplificador,
    Envio,
    Recepcion,
}

/// Dispara una medida y dice si el secuenciador terminó.
fn medir(c: &mut Cadena<'_>, que: Medida) -> bool {
    let n = u32::from(c.n);
    let propia = 1u32 << (4 + n);
    let ancho = u32::from(c.ancho);
    // Si la banda base le deja la radio al secuenciador.
    let (orden, con_radio) = match que {
        Medida::FugaGruesa => (if c.cinco { 0x008 } else { 0x108 }, Some(1)),
        Medida::FugaFina => (if c.cinco { 0x508 } else { 0x208 }, Some(1)),
        Medida::FugaAmplificador => (0x308, Some(1)),
        Medida::Envio => (0x008 | (0x8 + ancho) << 8, Some(0)),
        Medida::Recepcion => (0x008 | (0xc + ancho) << 8, Some(1)),
    };
    let control = 0x5670 + (n << 13);
    if let Some(v) = con_radio {
        poner_campo(c.r, control, 1 << 1, v);
    }
    escribir(c.r, 0x8000, (orden | propia) + 1);
    espera::pausa_us(15);
    let r = &mut *c.r;
    let listo = espera::hasta(8200, || campo(r, 0xbff8, 0xff) == 0x55);
    poner_campo(r, 0x8010, 0xff, 0);
    poner_campo(r, control, 1 << 1, 0);
    listo
}

/// La radio puesta para medir la fuga y el envío.
fn radio_de_envio(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    if c.cinco {
        c.rf(0x64, 0x0003_8000, 0)?;
        c.rf(0x7f, 1 << 7, 1)?;
    } else {
        c.rf(0x51, 1 << 19, 0)?;
        c.rf(0x51, 1 << 11, 0)?;
        c.rf(0x52, 1 << 11, 1)?;
    }
    c.rf(0x65, 0x000f_0000, 0xf)?;
    c.rf(0x55, 0x1f, 0)?;
    c.rf(0xef, 1 << 2, 1)?;
    c.rf(0x00, TODO_RF, 0x403e1)?;
    espera::pausa_us(10);
    c.rf(0x11, 0x3, 0)?;
    c.rf(0x11, 0x70, 6)
}

/// La fuga del oscilador local: gruesa y fina, cada una seguida de la del
/// amplificador.
fn fuga(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    poner_campo(c.r, 0x802c, 0x0fff, 0x021);
    for (ganancia, puntos, medida) in [
        (0x06, 0x09, Medida::FugaGruesa),
        (0x12, 0x1b, Medida::FugaAmplificador),
        (0x06, 0x09, Medida::FugaFina),
        (0x12, 0x1b, Medida::FugaAmplificador),
    ] {
        c.rf(0x11, 0x1_f000, ganancia)?;
        c.bb(0x81cc, 0x3f, puntos);
        medir(c, medida);
    }
    Ok(())
}

/// El envío, en tres potencias. Contesta la corrección que corresponde.
fn envio(c: &mut Cadena<'_>, banda: &Banda) -> Result<u32, Fallo> {
    let mut listo = true;
    for (g, (seguimiento, ganancia)) in banda.seguimiento.into_iter().zip(banda.ganancia_tx).enumerate() {
        c.rf(0x11, 0x3, 0)?;
        c.rf(0x11, 0x70, seguimiento)?;
        c.rf(0x11, 0x1_f000, ganancia)?;
        c.bb(0x81cc, TODO, 0x12);
        c.bb(0x8154, 1 << 8, 1);
        c.bb(0x8154, 1 << 4, 1);
        c.bb(0x8154, 1 << 2, 0);
        c.bb(0x8154, 0x3, g as u32 + 1);
        poner_campo(c.r, 0x802c, 0x0fff, 0x00b);
        poner_campo(c.r, 0x8010, 0xff, 0);
        listo = medir(c, Medida::Envio);
    }
    Ok(if listo { SIN_CORRECCION } else { DESCARTADA })
}

/// Los relojes y la banda base para medir la recepción.
fn preparar_recepcion(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    let n = u32::from(c.n);
    let propio = n << 13;
    poner_campo(c.r, 0x20fc, 0xffff_0000, 0x0101 << n);
    let (reloj, acuse) = match c.ancho {
        3 => (RelojAdc::Mhz1920, 2),
        2 => (RelojAdc::Mhz960, 1),
        _ => (RelojAdc::Mhz480, 0),
    };
    poner_campo(c.r, 0x5670 + propio, 1 << 13, 1);
    reloj_de_recepcion(c.r, n, reloj);
    poner_campo(c.r, 0x5670 + propio, 0x6000_0000, acuse);
    c.rf(0x8f, 1 << 12, 1)?;
    poner_campo(c.r, 0x12b8 + propio, 1 << 30, 1);
    for v in [0x0f, 0x03] {
        poner_campo(c.r, 0x030c, 0xff00_0000, v);
    }
    for v in [0x0001, 0x0041] {
        poner_campo(c.r, 0x032c, 0xffff_0000, v);
    }
    poner_campo(c.r, 0x20fc, 0xffff_0000, 0x1101 << n);
    Ok(())
}

/// La recepción, en cuatro ganancias. Contesta la corrección que corresponde.
fn recepcion(c: &mut Cadena<'_>, banda: &Banda, seis: bool) -> Result<u32, Fallo> {
    let ancho_de_antes = rf_leer(c.r, CHIP, c.n, 0x00, 0xc000)?;
    if c.n == 1 {
        // La cadena B toma el sintetizador de la A.
        c.rf(0xdc, 0x300, 0x3)?;
        let modo = rf_leer(c.r, CHIP, 1, 0x17, 0xc00)?;
        c.rf(0x1f, 0x0003_0000, modo)?;
        let canal = rf_leer(c.r, CHIP, 1, 0x17, 0x3ff)?;
        c.rf(0x1f, 0x3ff, canal)?;
    }
    c.rf(0x00, 0xf_0000, 0xc)?;
    c.rf(0x00, 0xc000, 0)?;
    if !c.cinco {
        c.rf(0x84, 0x000f_0000, 0x9)?;
    } else {
        c.rf(0x89, 0xf, if seis { 0x9 } else { 0x8 })?;
    }
    espera::pausa_us(10);

    let mut listo = true;
    for (g, (ganancia, atenuador)) in banda.ganancia_rx.into_iter().zip(banda.atenuador).enumerate() {
        c.rf(0x00, 0x3ff0, ganancia)?;
        if c.cinco {
            c.rf(0x8c, 0xf0, atenuador)?;
        } else {
            c.rf(0x83, 0xf000, atenuador)?;
        }
        c.bb(0x8154, 1 << 8, 1);
        c.bb(0x8154, 1 << 4, 0);
        c.bb(0x8154, 0x7, g as u32);
        listo = medir(c, Medida::Recepcion);
    }
    if c.n == 1 {
        c.rf(0xdc, 0x300, 0)?;
    }
    c.rf(0x00, 0xc000, ancho_de_antes)?;
    Ok(if listo { SIN_CORRECCION } else { DESCARTADA })
}

fn calibrar_cadena(c: &mut Cadena<'_>, seis: bool) -> Result<(), Fallo> {
    let n = u32::from(c.n);
    let banda = &BANDAS[usize::from(c.cinco) + usize::from(seis)];
    c.bb(0x8104, 0x1, 0);
    c.bb(0x8154, 1 << 3, 0);
    c.rf(0x05, 0x1, 0)?;
    escribir(c.r, 0x8008, 0x0000_0080);
    escribir(c.r, 0x8088, 0x81ff_010a);

    radio_de_envio(c)?;
    fuga(c)?;
    let de_envio = envio(c, banda)?;
    preparar_recepcion(c)?;
    let de_recepcion = recepcion(c, banda, seis)?;

    c.bb(0x8138, TODO, de_envio);
    c.bb(0x813c, TODO, de_recepcion);
    escribir(c.r, 0x8000, 0x1219 + (n << 4));
    espera::pausa_us(200);
    let r = &mut *c.r;
    espera::hasta(8200, || campo(r, 0xbff8, 0xff) == 0x55);
    poner_campo(r, 0x8010, 0xff, 0);
    escribir(r, 0x8008, 0);
    escribir(r, 0x8088, 0x8000_0000);
    c.rf(0xef, 1 << 2, 0)?;
    c.rf(0x00, 0xf_0000, 0x3)?;
    c.rf(0x05, 0x1, 1)
}

/// Calibra las dos cadenas en el canal puesto. No puede haber envíos en curso.
pub fn calibrar(r: &mut Regs<Bus>, s: &Sintonia) -> Result<(), Fallo> {
    escribir(r, 0x9fe0, 0);
    let banda = match (s.seis, s.cinco) {
        (true, _) => 2,
        (false, true) => 1,
        _ => 0,
    };
    for n in 0..2u8 {
        // El secuenciador lee de acá en qué canal está.
        let propia = 16 * u32::from(n);
        poner_campo(r, 0x9fe0, 0xff00_0000, 0x2a);
        poner_campo(r, 0x9fe4, 0x000f << propia, banda);
        poner_campo(r, 0x9fe4, 0x00f0 << propia, u32::from(s.ancho));
        poner_campo(r, 0x9fe4, 0xff00 << propia, u32::from(s.central));
        poner_campo(r, 0x9fe8, 0x00ff, 0x0d);

        let de_banda = DE_BANDA.map(|d| leer(r, d));
        let mut de_radio = [0; DE_RADIO.len()];
        for (v, dir) in de_radio.iter_mut().zip(DE_RADIO) {
            *v = rf_leer(r, CHIP, n, dir, TODO_RF)?;
        }
        let salio = preparar(r, n).and_then(|()| {
            calibrar_cadena(&mut Cadena { r: &mut *r, chip: CHIP, n, cinco: s.cinco, ancho: s.ancho }, s.seis)
        });
        let vuelta = devolver(r, n);
        for (v, dir) in de_banda.into_iter().zip(DE_BANDA) {
            escribir(r, dir, v);
        }
        for (v, dir) in de_radio.into_iter().zip(DE_RADIO) {
            rf_escribir(r, CHIP, n, dir, TODO_RF, v)?;
        }
        salio.and(vuelta)?;
    }
    r.comprobar("calibrar fase y cuadratura")
}
