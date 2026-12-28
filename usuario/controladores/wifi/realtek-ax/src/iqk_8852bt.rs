//! Calibración de fase y cuadratura (IQK) del 8852BT, en cada canal y por
//! cadena. Usa el mismo secuenciador que la del 8852B, con otra preparación:
//! otros relojes de los convertidores, la fuga en cuatro medidas sin
//! reintentos y la recepción en dos ganancias, con ajuste previo de cada una.

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, campo, escribir, leer, poner_campo, rf_escribir, rf_leer};
use crate::chip::Chip;
use crate::iqk_8852b::Cadena;
use crate::sintonia::{convertidores_8852bt, convertidores_8852bt_sin_ancho};
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8852bt;

const DE_BANDA: [u32; 4] = [0x2344, 0x5800, 0x7800, 0x0704];
const DE_RADIO: [u32; 8] = [0xde, 0xdf, 0x8b, 0x90, 0x97, 0x85, 0x05, 0x10005];

/// La banda base y el MAC antes de forzar los relojes: (registro, máscara,
/// valor).
const PREPARAR: &[(u32, u32, u32)] = &[
    (0x20fc, 0xffff_0000, 0x0303),
    (0x5864, 0x1800_0000, 0x3),
    (0x7864, 0x1800_0000, 0x3),
    (0x58c8, 0x0100_0000, 0x1),
    (0x78c8, 0x0100_0000, 0x1),
    (0x5864, 0xc000_0000, 0x3),
    (0x7864, 0xc000_0000, 0x3),
    (0x2008, 0x01ff_ffff, 0x1ff_ffff),
    (0x0c1c, 0x0000_0004, 0x1),
    (0x0700, 0x0800_0000, 0x1),
    (0x0c70, 0x0000_03ff, 0x3ff),
    (0x0c60, 0x0000_0003, 0x3),
    (0x0c6c, 0x0000_0001, 0x1),
    (0x58ac, 0x0800_0000, 0x1),
    (0x78ac, 0x0800_0000, 0x1),
    (0x0c3c, 0x0000_0200, 0x1),
    (0x2344, 0x8000_0000, 0x1),
    (0x4490, 0x8000_0000, 0x1),
];

const DEVOLVER: &[(u32, u32, u32)] = &[
    (0x20fc, 0xffff_0000, 0x0303),
    (0x12b8, 0x4000_0000, 0x0),
    (0x32b8, 0x4000_0000, 0x0),
    (0x5864, 0xc000_0000, 0x0),
    (0x7864, 0xc000_0000, 0x0),
    (0x2008, 0x01ff_ffff, 0x0),
    (0x0c1c, 0x0000_0004, 0x0),
    (0x0700, 0x0800_0000, 0x0),
    (0x0c70, 0x0000_001f, 0x03),
    (0x0c70, 0x0000_03e0, 0x03),
    (0x12a0, 0x000f_f000, 0x00),
    (0x32a0, 0x000f_f000, 0x00),
    (0x0700, 0x0700_0000, 0x0),
    (0x0c3c, 0x0000_0200, 0x0),
    (0x2344, 0x8000_0000, 0x0),
    (0x20fc, 0xffff_0000, 0x0000),
    (0x58c8, 0x0100_0000, 0x0),
    (0x78c8, 0x0100_0000, 0x0),
];

/// Lo que cambia la medida de recepción entre las dos bandas, en sus dos
/// ganancias.
struct Recepcion {
    ganancia: [u32; 2],
    atenuador_2: [u32; 2],
    atenuador_1: [u32; 2],
    control: [u32; 2],
}

const RECEPCION_2: Recepcion =
    Recepcion { ganancia: [0x212, 0x310], atenuador_2: [0x00, 0x20], atenuador_1: [3, 2], control: [0, 2] };
const RECEPCION_5: Recepcion =
    Recepcion { ganancia: [0x110, 0x290], atenuador_2: [0x0f, 0x0f], atenuador_1: [2, 2], control: [4, 6] };

/// Los cuatro grupos del envío.
struct Envio {
    seguimiento: [u32; 4],
    ganancia: [u32; 4],
}

const ENVIO_2: Envio = Envio { seguimiento: [4, 4, 6, 6], ganancia: [0x08, 0x0e, 0x08, 0x0e] };
const ENVIO_5: Envio = Envio { seguimiento: [3, 3, 6, 6], ganancia: [0x08, 0x10, 0x08, 0x0e] };
const PUNTOS_DE_ENVIO: [u32; 4] = [0x09, 0x12, 0x1b, 0x24];

/// Fuerza el reloj de los convertidores de las dos cadenas: el de envío
/// (`dac`) o el de recepción (`adc`).
fn forzar_reloj(r: &mut Regs<Bus>, envio: bool, reloj: u32) {
    let (encender, valor) = if envio { (1 << 15, 0x7000) } else { (1 << 19, 0x0007_0000) };
    for d in [0x12a0, 0x32a0] {
        poner_campo(r, d, encender, 0);
        poner_campo(r, d, valor, reloj);
        poner_campo(r, d, encender, 1);
    }
}

/// Reinicia la parte analógica con el reloj nuevo.
fn reiniciar_analogica(r: &mut Regs<Bus>, alimentacion: [u32; 2], bloques: [u32; 2], pausa: u64) {
    poner_campo(r, 0x12b8, 1 << 30, 1);
    poner_campo(r, 0x32b8, 1 << 30, 1);
    espera::pausa_us(pausa);
    poner_campo(r, 0x030c, 0xff00_0000, alimentacion[0]);
    espera::pausa_us(pausa);
    poner_campo(r, 0x030c, 0xff00_0000, alimentacion[1]);
    poner_campo(r, 0x032c, 0xffff_0000, bloques[0]);
    espera::pausa_us(pausa);
    poner_campo(r, 0x032c, 0xffff_0000, bloques[1]);
}

fn preparar(r: &mut Regs<Bus>) {
    for &(dir, mascara, valor) in PREPARAR {
        poner_campo(r, dir, mascara, valor);
    }
    forzar_reloj(r, true, 7);
    forzar_reloj(r, false, 3);
    for cadena in 0..2 {
        convertidores_8852bt_sin_ancho(r, cadena);
    }
    poner_campo(r, 0x0700, 1 << 24, 1);
    poner_campo(r, 0x0700, 0x0600_0000, 2);
    reiniciar_analogica(r, [0x1f, 0x13], [0x0001, 0x0041], 10);
    poner_campo(r, 0x12b8, 1 << 28, 1);
    poner_campo(r, 0x20fc, 0xffff_0000, 0x3333);
}

/// Espera al secuenciador. Contesta `false` si ni siquiera terminó.
fn terminar(r: &mut Regs<Bus>) -> bool {
    espera::hasta(8200, || campo(r, 0xbff8, 0xff) == 0x55);
    espera::pausa_us(10);
    let listo = espera::hasta(400, || campo(r, 0x80fc, 0xffff) == 0x8000);
    espera::pausa_us(10);
    poner_campo(r, 0x8010, 0xff, 0);
    listo
}

fn lanzar(c: &mut Cadena<'_>, orden: u32) -> bool {
    escribir(c.r, 0x8000, orden + 1);
    terminar(c.r)
}

/// Lanza una medida con la banda base fija en modo de prueba.
fn lanzar_fija(c: &mut Cadena<'_>, orden: u32) -> bool {
    poner_campo(c.r, 0x5864, 1 << 29, 1);
    let listo = lanzar(c, orden);
    poner_campo(c.r, 0x5864, 1 << 29, 0);
    listo
}

/// Salió mal si el secuenciador terminó y dice que falló.
fn fallo(c: &mut Cadena<'_>, listo: bool) -> bool {
    listo && campo(c.r, 0x8008, 1 << 26) != 0
}

/// La fuga del oscilador local.
fn fuga(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    if c.cinco {
        c.rf(0x60, 0x7, 1)?;
    } else {
        c.rf(0x51, 1 << 19, 0)?;
        c.rf(0x51, 1 << 11, 0)?;
        c.rf(0x52, 1 << 11, 1)?;
    }
    c.rf(0x55, 0x1f, 0)?;
    c.rf(0xef, 1 << 2, 1)?;
    c.rf(0x33, 0xff, if c.cinco { 0x80 } else { 0x00 })?;
    c.rf(0x00, 0xf_fff0, 0x403e)?;
    c.rf(0x11, 0x3, 0)?;
    c.rf(0x11, 0x70, if c.cinco { 4 } else { 5 })?;
    espera::pausa_us(1);

    let propia = u32::from(c.n) << 4;
    let pasos = [(0x00, 0x09, 0x118), (0x12, 0x24, 0x318), (0x00, 0x09, 0x218), (0x12, 0x24, 0x318)];
    for (i, (ganancia, puntos, orden)) in pasos.into_iter().enumerate() {
        c.rf(0x11, 0x1_f000, ganancia)?;
        poner_campo(c.r, 0x5864, 1 << 29, 1);
        c.bb(0x81cc, 0x3f, puntos);
        if i == 0 {
            poner_campo(c.r, 0x802c, 0x0fff, 0x021);
        }
        lanzar(c, orden + propia);
        poner_campo(c.r, 0x5864, 1 << 29, 0);
    }
    Ok(())
}

/// El envío, en cuatro potencias.
fn envio(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    let grupos = if c.cinco { &ENVIO_5 } else { &ENVIO_2 };
    let propia = 1u32 << (4 + c.n);
    let mut listo = true;
    for (g, puntos) in PUNTOS_DE_ENVIO.into_iter().enumerate() {
        c.rf(0x11, 0x3, 0)?;
        c.rf(0x11, 0x70, grupos.seguimiento.get(g).copied().unwrap_or(0))?;
        c.rf(0x11, 0x1_f000, grupos.ganancia.get(g).copied().unwrap_or(0))?;
        if c.cinco {
            c.bb(0x81cc, 0xffff_ffff, puntos);
        }
        c.bb(0x8154, 1 << 8, 1);
        c.bb(0x8154, 1 << 4, 1);
        c.bb(0x8154, 1 << 2, 0);
        c.bb(0x8154, 0x3, g as u32);
        poner_campo(c.r, 0x802c, 0x0fff, 0x009);
        c.bb(0x81cc, 0x3f, puntos);
        lanzar(c, 0x408 | propia);
        c.bb(0x81cc, 0x3f, puntos);
        listo = lanzar(c, 0x008 | propia | (0x8 + u32::from(c.ancho)) << 8);
    }
    if fallo(c, listo) {
        c.bb(0x8124, 0x0f00, 0);
    }
    Ok(())
}

/// Los relojes con los que se mide la recepción.
fn reloj_de_recepcion(r: &mut Regs<Bus>, ochenta: bool, rfe: u8) {
    poner_campo(r, 0x20fc, 0xffff_0000, 0x0303);
    forzar_reloj(r, false, if ochenta { 2 } else { 1 });
    for cadena in 0..2 {
        convertidores_8852bt(r, cadena, ochenta, rfe);
    }
    espera::pausa_us(1);
    poner_campo(r, 0x0700, 1 << 24, 1);
    poner_campo(r, 0x0700, 0x0600_0000, u32::from(ochenta));
    for base in [0, 0x100] {
        poner_campo(r, 0xc0d4 + base, 0x0c00_0000, if ochenta { 2 } else { 3 });
        poner_campo(r, 0xc0d8 + base, 0x1e0, if ochenta { 8 } else { 0xf });
    }
    for base in [0, 0x100] {
        poner_campo(r, 0xc0d4 + base, 0x780, 0x8);
        poner_campo(r, 0xc0d4 + base, 0x7800, 0x2);
    }
    poner_campo(r, 0xc0c4, 0x003e_0000, 0);
    reiniciar_analogica(r, [0x0f, 0x03], [0xa001, 0xa041], 1);
    poner_campo(r, 0x20fc, 0xffff_0000, 0x3333);
    // Y se vacía la cola del convertidor.
    poner_campo(r, 0x20fc, 0xffff_0000, 0x0303);
    espera::pausa_us(10);
    poner_campo(r, 0x20fc, 0xffff_0000, 0x3333);
}

/// La recepción, en dos ganancias.
fn recepcion(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    let puerta = if c.cinco { 1 << 7 } else { 1 << 8 };
    c.rf(0x00, 0xf_0000, 0xc)?;
    c.rf(0x20, puerta, 1)?;
    let sintonia = c.leer_rf(0x18)?;
    c.rf(0x1f, TODO_RF, sintonia)?;

    let g = if c.cinco { &RECEPCION_5 } else { &RECEPCION_2 };
    let propia = 1u32 << (4 + c.n);
    let camino = u32::from(c.n) << 1;
    let mut listo = true;
    let pasos = g.ganancia.into_iter().zip(g.atenuador_2).zip(g.atenuador_1).zip(g.control);
    for (i, (((ganancia, atenuador_2), atenuador_1), control)) in pasos.enumerate() {
        c.rf(0x00, 0x3ff0, ganancia)?;
        if c.cinco {
            c.rf(0x8c, 0x7f, atenuador_2)?;
            c.rf(0x8c, 0x180, atenuador_1)?;
        } else {
            c.rf(0x83, 0x1_fc00, atenuador_2)?;
            c.rf(0x83, 0x300, atenuador_1)?;
        }
        c.bb(0x8154, 1 << 8, 1);
        c.bb(0x8154, 1 << 4, 0);
        c.bb(0x8154, 0x7, 2 * i as u32);
        c.rf(0x1e, TODO_RF, 0x80013)?;
        espera::pausa_us(200);

        // La ganancia que eligió la radio se le pasa al secuenciador.
        let modo = c.leer_rf(0x00)?;
        poner_campo(c.r, 0x8024, 0x000f_ffff, modo);
        poner_campo(c.r, 0x8044, 0xe000, control);
        poner_campo(c.r, 0x802c, 0x0fff_0000, 0x011);
        lanzar_fija(c, 0x508 | propia | camino);

        c.rf(0x1e, TODO_RF, 0x80013)?;
        espera::pausa_us(200);
        poner_campo(c.r, 0x802c, 0x0fff_0000, 0x011);
        lanzar_fija(c, 0x608 | propia);
        listo = lanzar_fija(c, 0x008 | propia | (0xb + u32::from(c.ancho)) << 8);
    }
    if fallo(c, listo) {
        c.bb(0x8124, 0x000f, 0);
    }
    c.rf(0x20, 1 << 8, 0)
}

/// Deja el secuenciador y la radio como estaban.
fn cerrar(c: &mut Cadena<'_>) -> Result<(), Fallo> {
    c.bb(0x8138, 0xffff_ffff, 0x4000_0000);
    c.bb(0x813c, 0xffff_ffff, 0x4000_0000);
    escribir(c.r, 0x8000, 0x0e19 + (u32::from(c.n) << 4));
    terminar(c.r);
    escribir(c.r, 0x8008, 0);
    escribir(c.r, 0x8088, 0x8000_0000);
    escribir(c.r, 0x808c, 0);
    poner_campo(c.r, 0x8220, 1 << 16, 0);
    c.bb(0x8120, 1 << 28, 0);
    c.rf(0xef, 1 << 2, 0)?;
    c.rf(0x00, 0xf_0000, 0x3)?;
    c.rf(0x05, 0x1, 1)?;
    c.rf(0x10005, 0x1, 1)
}

fn calibrar_cadena(c: &mut Cadena<'_>, rfe: u8) -> Result<(), Fallo> {
    c.bb(0x8104, 0x1, 0);
    c.bb(0x8154, 1 << 3, 0);
    c.bb(0x8138, 0xffff_ffff, 0x4000_0000);
    c.bb(0x813c, 0xffff_ffff, 0x4000_0000);
    c.rf(0x05, 0x1, 0)?;
    c.rf(0x10005, 0x1, 0)?;
    escribir(c.r, 0x8008, 0x0000_0080);
    escribir(c.r, 0x8088, 0x81ff_010a);

    fuga(c)?;
    envio(c)?;
    reloj_de_recepcion(c.r, c.ancho == 2, rfe);
    recepcion(c)?;
    cerrar(c)
}

/// Calibra las dos cadenas en el canal puesto. No puede haber envíos en curso.
pub fn calibrar(r: &mut Regs<Bus>, cinco: bool, ancho: u8, rfe: u8) -> Result<(), Fallo> {
    escribir(r, 0x9fe0, 0);
    for n in 0..2u8 {
        let de_banda = DE_BANDA.map(|d| leer(r, d));
        let mut de_radio = [0; DE_RADIO.len()];
        for (v, dir) in de_radio.iter_mut().zip(DE_RADIO) {
            *v = rf_leer(r, CHIP, n, dir, TODO_RF)?;
        }
        preparar(r);
        let salio = calibrar_cadena(&mut Cadena { r: &mut *r, chip: CHIP, n, cinco, ancho }, rfe);
        for &(dir, mascara, valor) in DEVOLVER {
            poner_campo(r, dir, mascara, valor);
        }
        for (v, dir) in de_banda.into_iter().zip(DE_BANDA) {
            escribir(r, dir, v);
        }
        for (v, dir) in de_radio.into_iter().zip(DE_RADIO) {
            rf_escribir(r, CHIP, n, dir, TODO_RF, v)?;
        }
        salio?;
    }
    r.comprobar("calibrar fase y cuadratura")
}
