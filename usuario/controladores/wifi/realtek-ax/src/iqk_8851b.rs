//! Calibración de fase y cuadratura (IQK) del 8851B, en cada canal (tiene una
//! sola cadena): la fuga del oscilador local en diez ganancias, el envío en una
//! potencia en 2,4 GHz y en dos en 5 GHz, y la recepción en cuatro ganancias.

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, escribir, leer, poner_campo, rf_escribir, rf_leer};
use crate::chip::Chip;
use crate::iqk_8852b::Cadena;
use crate::sintonia::Sintonia;
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8851b;
const SIN_CORRECCION: u32 = 0x4000_0000;

const DE_BANDA: [u32; 7] = [0xc0d4, 0xc0d8, 0xc0c4, 0xc0ec, 0xc0e8, 0x12a0, 0xc0f0];
const DE_RADIO: [u32; 8] = [0xef, 0xde, 0x00, 0x1e, 0x02, 0x85, 0x90, 0x05];

/// Las diez medidas de la fuga: ganancia de banda base, tono y lugar de la
/// tabla donde queda (en 5 GHz el lugar va 0x80 más arriba).
const GANANCIAS_DE_FUGA: [u32; 10] = [0x02, 0x06, 0x0a, 0x0c, 0x0e, 0x10, 0x12, 0x14, 0x16, 0x17];
const LUGARES_DE_FUGA: [u32; 10] = [0x00, 0x04, 0x08, 0x0c, 0x0e, 0x10, 0x12, 0x14, 0x16, 0x17];
const TONOS_DE_FUGA_2G: [u32; 10] = [0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x12, 0x12, 0x12, 0x1b];
const TONOS_DE_FUGA_5G: [u32; 10] = [0x09, 0x09, 0x09, 0x12, 0x12, 0x12, 0x1b, 0x1b, 0x1b, 0x1b];

/// Las ganancias de la recepción: (radio, atenuador, AGC).
const RECEPCION_2G: [(u32, u32, u32); 4] =
    [(0x10e, 0x0, 0x0), (0x116, 0xf, 0x1), (0x28e, 0x0, 0x2), (0x296, 0xf, 0x3)];
const RECEPCION_5G: [(u32, u32, u32); 4] =
    [(0x10c, 0xf, 0x4), (0x112, 0xf, 0x5), (0x28c, 0xf, 0x6), (0x292, 0xf, 0x7)];

/// Las órdenes del secuenciador que se repiten.
#[derive(Clone, Copy)]
enum Medida {
    Envio,
    EnvioAngosto,
    AgcDeRecepcion,
    Recepcion,
    RecepcionAngosta,
}

/// Espera a que el secuenciador termine y deje listo su informe.
fn esperar(r: &mut Regs<Bus>) -> bool {
    let termino = espera::hasta(8200, || campo(r, 0xbff8, 0xff) == 0x55);
    espera::pausa_us(10);
    let informo = espera::hasta(200, || campo(r, 0x80fc, 0xffff) == 0x8000);
    espera::pausa_us(10);
    poner_campo(r, 0x8010, 0xff, 0);
    termino && informo
}

fn medir(c: &mut Cadena<'_>, que: Medida) -> bool {
    let ancho = u32::from(c.ancho);
    let (orden, radio) = match que {
        Medida::Envio => (0x008 | (0x8 + ancho) << 8, 0),
        Medida::EnvioAngosto => (0x408, 0),
        Medida::AgcDeRecepcion => (0x708, 1),
        Medida::Recepcion => (0x008 | (0xc + ancho) << 8, 1),
        Medida::RecepcionAngosta => (0x608, 1),
    };
    poner_campo(c.r, 0x5670, 1 << 1, radio);
    match que {
        Medida::EnvioAngosto => poner_campo(c.r, 0x802c, 0x0000_0fff, 0x11),
        Medida::RecepcionAngosta => poner_campo(c.r, 0x802c, 0x0fff_0000, 0x011),
        _ => {}
    }
    escribir(c.r, 0x8000, (orden | 1 << 4) + 1);
    let listo = esperar(c.r);
    poner_campo(c.r, 0x5670, 1 << 1, 0);
    listo
}

/// Si la última medida terminó y el secuenciador informó que no le salió.
fn salio_mal(r: &mut Regs<Bus>, listo: bool) -> bool {
    listo && leer(r, 0x8008) & (1 << 26) != 0
}

/// Fuerza el reloj de los convertidores de envío a 960 MHz.
pub(crate) fn reloj_de_envio(r: &mut Regs<Bus>) {
    poner_campo(r, 0x12a0, 1 << 15, 0);
    poner_campo(r, 0x12a0, 0x7000, 7);
    poner_campo(r, 0x12a0, 1 << 15, 1);
}

/// Fuerza el reloj de los convertidores de recepción: a 1920 MHz (`rapido`) o a
/// 960 MHz.
pub(crate) fn reloj_de_recepcion(r: &mut Regs<Bus>, rapido: bool) {
    let (codigo, datos) = if rapido {
        (3, [0x9, 0x0, 0x0, 0x3, 0xf, 0xa, 0x49])
    } else {
        (2, [0x8, 0x2, 0x2, 0x4, 0xf, 0xa, 0x92])
    };
    poner_campo(r, 0x12a0, 1 << 19, 0);
    poner_campo(r, 0x12a0, 0x0007_0000, codigo);
    poner_campo(r, 0x12a0, 1 << 19, 1);
    let campos = [
        (0xc0d4, 0x0000_0780),
        (0xc0d4, 0x0000_7800),
        (0xc0d4, 0x0c00_0000),
        (0xc0d8, 0x0000_01e0),
        (0xc0c4, 0x003e_0000),
        (0xc0e8, 0xffff_0000),
        (0x12a0, 0xff80_0000),
    ];
    for ((dir, mascara), valor) in campos.into_iter().zip(datos) {
        poner_campo(r, dir, mascara, valor);
    }
}

/// La banda base y la parte analógica puestas para calibrar.
fn preparar(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    c.rf(0x10005, 0x1, 0)?;
    for (bit, v) in [(16, 1), (20, 0), (24, 1), (28, 0)] {
        poner_campo(c.r, 0x20fc, 1 << bit, v);
    }
    escribir(c.r, 0x5670, 0xf801_fffd);
    poner_campo(c.r, 0x5670, 1 << 14, 1);
    poner_campo(c.r, 0x5670, 1 << 31, 1);
    reloj_de_envio(c.r);
    poner_campo(c.r, 0x5670, 1 << 13, 1);
    reloj_de_recepcion(c.r, true);
    poner_campo(c.r, 0x5670, 0x6000_0000, 2);
    for _ in 0..2 {
        poner_campo(c.r, 0x12b8, 1 << 30, 1);
        espera::pausa_us(2);
        for (dir, mascara, valor, pausa) in [
            (0x030c, 0xff00_0000, 0x1f, 10),
            (0x030c, 0xff00_0000, 0x13, 2),
            (0x032c, 0xffff_0000, 0x0001, 2),
            (0x032c, 0xffff_0000, 0x0041, 10),
        ] {
            poner_campo(c.r, dir, mascara, valor);
            espera::pausa_us(pausa);
        }
    }
    poner_campo(c.r, 0x20fc, 1 << 20, 1);
    poner_campo(c.r, 0x20fc, 1 << 28, 1);

    c.rf(0x05, 0x1, 0)?;
    escribir(c.r, 0x8008, 0x0000_0080);
    escribir(c.r, 0x8088, 0x81ff_010a);
    Ok(())
}

/// La radio puesta para medir la fuga y el envío.
fn radio_de_envio(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    if c.cinco {
        c.rf(0x60, 0x7, 0)?;
    } else {
        c.rf(0x51, 1 << 19, 0)?;
        c.rf(0x51, 1 << 11, 0)?;
        c.rf(0x52, 1 << 11, 0)?;
    }
    c.rf(0x55, 0x1f, 0x4)?;
    c.rf(0xef, 1 << 2, 1)?;
    c.rf(0x00, 0xf_fff0, 0x403e)?;
    c.rf(0x11, 0x3, 0)?;
    c.rf(0x11, 0x70, if c.cinco { 0x7 } else { 0x6 })?;
    c.rf(0x11, 0x1_f000, if c.cinco { 0x7 } else { 0x10 })?;
    espera::pausa_us(1);
    Ok(())
}

fn fuga(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    let (tonos, banco, seguimiento) =
        if c.cinco { (TONOS_DE_FUGA_5G, 0x80, 0x7) } else { (TONOS_DE_FUGA_2G, 0, 0x6) };
    c.rf(0xdf, 1 << 2, 0)?;
    c.rf(0x11, 0x3, 0)?;
    c.rf(0x11, 0x70, seguimiento)?;
    for ((ganancia, lugar), tono) in GANANCIAS_DE_FUGA.into_iter().zip(LUGARES_DE_FUGA).zip(tonos) {
        c.rf(0x11, 0x1_f000, ganancia)?;
        c.rf(0x33, 0xff, lugar | banco)?;
        poner_campo(c.r, 0x5670, 1 << 1, 1);
        // Gruesa y fina.
        for orden in [0x109u32, 0x309] {
            poner_campo(c.r, 0x81cc, 0x3f, tono);
            poner_campo(c.r, 0x802c, 0x0000_0fff, 0x021);
            escribir(c.r, 0x8000, orden | 1 << 4);
            esperar(c.r);
        }
        poner_campo(c.r, 0x5670, 1 << 1, 0);
    }
    Ok(())
}

/// El envío. Deja la corrección que corresponde.
fn envio(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    // (rango de potencia, seguimiento, ganancia de banda base, tono,
    // atenuador del mezclador, lugar en la tabla).
    let grupos: &[(u32, u32, u32, u32, u32, u32)] = if c.cinco {
        &[(0, 7, 0x08, 0x12, 0, 2), (0, 7, 0x0d, 0x12, 2, 3)]
    } else {
        &[(0, 6, 0x10, 0x12, 0, 0)]
    };
    escribir(c.r, 0x810c, if c.cinco { 0x3333_2222 } else { 0 });
    let mut angosta = SIN_CORRECCION;
    let mut listo = false;
    for &(potencia, seguimiento, ganancia, tono, atenuador, lugar) in grupos {
        c.rf(0x11, 0x3, potencia)?;
        c.rf(0x11, 0x70, seguimiento)?;
        c.rf(0x11, 0x1_f000, ganancia)?;
        if c.cinco {
            c.rf(0x60, 0x7, atenuador)?;
        }
        poner_campo(c.r, 0x8154, 1 << 8, 1);
        poner_campo(c.r, 0x8154, 1 << 3, 1);
        poner_campo(c.r, 0x8154, 1 << 2, 0);
        poner_campo(c.r, 0x8154, 0x3, lugar);
        poner_campo(c.r, 0x8010, 0xff, 0);
        escribir(c.r, 0x81cc, tono);
        medir(c, Medida::EnvioAngosto);
        angosta = leer(c.r, 0x8138) | 0x2;
        escribir(c.r, 0x81cc, tono);
        listo = medir(c, Medida::Envio);
    }
    let salida = if salio_mal(c.r, listo) { angosta } else { SIN_CORRECCION };
    escribir(c.r, 0x8138, salida);
    Ok(())
}

/// Los relojes, la banda base y la radio para medir la recepción.
fn preparar_recepcion(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    c.rf(0x8f, 1 << 12, 1)?;
    poner_campo(c.r, 0x20fc, 0xffff_0000, 0x0101);
    poner_campo(c.r, 0x5670, 1 << 13, 1);
    reloj_de_recepcion(c.r, false);
    let ochenta = c.ancho == 2;
    poner_campo(c.r, 0x5670, 0x6000_0000, u32::from(ochenta));
    poner_campo(c.r, 0xc0ec, 0x0000_6000, if ochenta { 0 } else { 2 });
    poner_campo(c.r, 0x12b8, 1 << 30, 1);
    for v in [0x0f, 0x03] {
        poner_campo(c.r, 0x030c, 0xff00_0000, v);
    }
    for v in [0x0001, 0x0041] {
        poner_campo(c.r, 0x032c, 0xffff_0000, v);
    }
    poner_campo(c.r, 0x20fc, 0xffff_0000, 0x1101);

    c.rf(0x00, 0x000f_0000, 0xc)?;
    c.rf(0x1e, 1 << 19, 0)?;
    c.rf(0x1e, 1 << 19, 1)?;
    // La FIFO de los convertidores arranca de cero.
    poner_campo(c.r, 0x20fc, 0xffff_0000, 0x0101);
    espera::pausa_us(10);
    poner_campo(c.r, 0x20fc, 0xffff_0000, 0x1111);
    Ok(())
}

/// Escribe dos entradas de la tabla de ganancia de recepción de 5 GHz.
fn tabla_de_ganancia(c: &mut Cadena<'_>, primera: u32) -> Result<(), Fallo> {
    for (dir, valor) in [(0xef, 0x1000), (0x33, 0x4), (0x3f, primera), (0x33, 0x5), (0x3f, 0x27), (0xef, 0)] {
        c.rf(dir, TODO_RF, valor)?;
    }
    Ok(())
}

/// La recepción, en cuatro ganancias. Deja la corrección que corresponde.
fn recepcion(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    let mut llave = 0;
    if c.cinco {
        tabla_de_ganancia(c, 0x17)?;
        llave = rf_leer(c.r, CHIP, c.n, 0x8c, 0x20)?;
        c.rf(0x00, 0x000f_0000, 0xc)?;
    }
    let grupos = if c.cinco { RECEPCION_5G } else { RECEPCION_2G };
    let mut angosta = SIN_CORRECCION;
    let mut listo = false;
    for (g, (ganancia, atenuador, agc)) in grupos.into_iter().enumerate() {
        c.rf(0x00, 0x3ff0, ganancia)?;
        if c.cinco {
            c.rf(0x8c, 0xf, atenuador)?;
            c.rf(0x8c, 0x20, 1)?;
        } else {
            c.rf(0x83, 0x0f00, atenuador)?;
        }
        poner_campo(c.r, 0x8154, 1 << 8, 1);
        poner_campo(c.r, 0x8154, 1 << 3, 0);
        poner_campo(c.r, 0x8154, 0x7, g as u32);
        c.rf(0x1e, TODO_RF, 0x80013)?;
        espera::pausa_us(if c.cinco { 100 } else { 10 });
        let modo = c.leer_rf(0x00)?;
        poner_campo(c.r, 0x8024, 0x000f_ffff, modo);
        poner_campo(c.r, 0x8044, 0x0000_e000, agc);
        poner_campo(c.r, 0x802c, 0x0fff_0000, 0x11);
        medir(c, Medida::AgcDeRecepcion);
        c.rf(0x1e, 0x3f, 0x13)?;
        medir(c, Medida::RecepcionAngosta);
        angosta = leer(c.r, 0x813c) | 0x2;
        listo = medir(c, Medida::Recepcion);
    }
    let mal = salio_mal(c.r, listo);
    if mal && c.cinco {
        poner_campo(c.r, 0x8124, 0x000f, 0);
    }
    escribir(c.r, 0x813c, if mal { angosta } else { SIN_CORRECCION });
    if c.cinco {
        c.rf(0x8c, 0x20, llave)?;
        tabla_de_ganancia(c, 0x37)?;
    }
    Ok(())
}

fn calibrar_cadena(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    preparar(c)?;
    radio_de_envio(c)?;
    fuga(c)?;
    envio(c)?;
    preparar_recepcion(c)?;
    recepcion(c)
}

/// Saca al secuenciador, a la radio y a la parte analógica del modo de
/// calibración.
fn cerrar(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    escribir(c.r, 0x8000, 0x0000_1219);
    espera::pausa_us(10);
    esperar(c.r);
    c.rf(0xef, 1 << 2, 0)?;
    c.rf(0xdf, 1 << 12, 0)?;
    escribir(c.r, 0x8008, 0);
    escribir(c.r, 0x8088, 0x8000_0000);

    poner_campo(c.r, 0x12b8, 1 << 30, 0);
    for (bit, v) in [(16, 1), (20, 0), (24, 1), (28, 0)] {
        poner_campo(c.r, 0x20fc, 1 << bit, v);
    }
    escribir(c.r, 0x5670, 0);
    poner_campo(c.r, 0x12a0, 0x000f_f000, 0);
    for bit in [16, 24] {
        poner_campo(c.r, 0x20fc, 1 << bit, 0);
    }
    c.rf(0x10005, 0x1, 1)
}

/// Calibra la cadena en el canal puesto. No puede haber envíos en curso.
pub fn calibrar(r: &mut Regs<Bus>, s: &Sintonia) -> Result<(), Fallo> {
    poner_campo(r, 0x9fe0, 0xff00_0000, 0x14);
    let de_banda = DE_BANDA.map(|d| leer(r, d));
    let mut de_radio = [0; DE_RADIO.len()];
    for (v, dir) in de_radio.iter_mut().zip(DE_RADIO) {
        *v = rf_leer(r, CHIP, 0, dir, TODO_RF)?;
    }
    let mut c = Cadena { r: &mut *r, chip: CHIP, n: 0, cinco: s.cinco, ancho: s.ancho };
    let salio = calibrar_cadena(&mut c);
    let cerrado = cerrar(&mut c);
    for (v, dir) in de_banda.into_iter().zip(DE_BANDA) {
        escribir(r, dir, v);
    }
    for (v, dir) in de_radio.into_iter().zip(DE_RADIO) {
        rf_escribir(r, CHIP, 0, dir, TODO_RF, v)?;
    }
    salio.and(cerrado)?;
    r.comprobar("calibrar fase y cuadratura")
}
