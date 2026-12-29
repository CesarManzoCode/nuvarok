//! La banda base y la radio: se alimentan, se cargan sus tablas (vienen como
//! elementos del archivo de firmware) y se prepara el bloque de calibración.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Con, Fallo};
use realtek_wifi::Regs;

use crate::archivo::{Archivo, ELEMENTO_BB, ELEMENTO_NCTL, recorrer};
use crate::chip::{Chip, Parametros};
use crate::mac;
use crate::ordenes::{CATEGORIA_EXTERNA, Orden, Ordenes};
use crate::transporte::Bus;

/// Donde empiezan los registros de la banda base.
const BASE: u32 = 0x1_0000;
/// Los veinte bits de un registro de la radio.
pub const TODO_RF: u32 = 0xf_ffff;
/// Un dato de la tabla que dice que ese registro no se toca.
const SALTAR: u32 = 0xbabe_cafe;
/// Pares por orden y órdenes por cadena de los registros de radio que se
/// comunican al firmware.
const PARES_POR_ORDEN: usize = 500;
const ORDENES_POR_CADENA: usize = 3;

pub fn leer(r: &mut Regs<Bus>, dir: u32) -> u32 {
    r.l32(BASE + dir)
}

pub fn escribir(r: &mut Regs<Bus>, dir: u32, valor: u32) {
    r.e32(BASE + dir, valor);
}

pub fn poner(r: &mut Regs<Bus>, dir: u32, bits: u32) {
    r.poner32(BASE + dir, bits);
}

pub fn quitar(r: &mut Regs<Bus>, dir: u32, bits: u32) {
    r.quitar32(BASE + dir, bits);
}

pub fn campo(r: &mut Regs<Bus>, dir: u32, mascara: u32) -> u32 {
    r.campo32(BASE + dir, mascara)
}

pub fn poner_campo(r: &mut Regs<Bus>, dir: u32, mascara: u32, valor: u32) {
    r.poner_campo32(BASE + dir, mascara, valor);
}

pub fn cadenas(chip: Chip) -> u8 {
    if chip == Chip::R8851b { 1 } else { 2 }
}

/// La ventana directa a los registros de la radio de una cadena.
fn directo(chip: Chip, cadena: u8, dir: u32) -> u32 {
    let base = if chip == Chip::R8852a { 0xc000 } else { 0xe000 };
    base + u32::from(cadena) * 0x1000 + (dir & 0xff) * 4
}

/// El 8852A llega siempre a la radio por la ventana directa; los demás solo
/// para los registros marcados con el bit 16, y el resto por el puerto serie.
fn por_ventana(chip: Chip, dir: u32) -> bool {
    chip == Chip::R8852a || dir & (1 << 16) != 0
}

fn serie_libre(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    let libre = espera::hasta(30, || leer(r, 0x174c) & (1 << 24 | 1 << 25) == 0);
    if libre {
        Ok(())
    } else {
        Err(Fallo::nuevo(Causa::PlazoVencido, "el puerto serie de la radio sigue ocupado"))
    }
}

/// Lee un campo de un registro de la radio.
pub fn rf_leer(r: &mut Regs<Bus>, chip: Chip, cadena: u8, dir: u32, mascara: u32) -> Result<u32, Fallo> {
    let mascara = mascara & TODO_RF;
    if por_ventana(chip, dir) {
        return Ok(campo(r, directo(chip, cadena, dir), mascara));
    }
    serie_libre(r)?;
    poner_campo(r, 0x0378, 0x7ff, u32::from(cadena) << 8 | (dir & 0xff));
    espera::pausa_us(2);
    let hecho = espera::hasta(30, || leer(r, 0x174c) & (1 << 26) != 0);
    if !hecho {
        return Err(Fallo::nuevo(Causa::PlazoVencido, format!("la radio no contestó al leer {dir:#x}")));
    }
    Ok((leer(r, 0x174c) & mascara) >> mascara.trailing_zeros())
}

/// Escribe `valor` en un campo de un registro de la radio.
pub fn rf_escribir(r: &mut Regs<Bus>, chip: Chip, cadena: u8, dir: u32, mascara: u32, valor: u32) -> Result<(), Fallo> {
    let mascara = mascara & TODO_RF;
    if mascara == 0 {
        return Ok(());
    }
    if por_ventana(chip, dir) {
        let d = directo(chip, cadena, dir);
        let v = leer(r, d);
        let nuevo = (v & !mascara) | (valor.wrapping_shl(mascara.trailing_zeros()) & mascara);
        escribir(r, d, nuevo);
        return Ok(());
    }
    serie_libre(r)?;
    let mut dato = valor & TODO_RF;
    let mut con_mascara = 0;
    if mascara != TODO_RF {
        con_mascara = 1 << 31;
        poner_campo(r, 0x0374, TODO_RF, mascara);
        dato = valor.wrapping_shl(mascara.trailing_zeros()) & TODO_RF;
    }
    escribir(r, 0x0370, con_mascara | u32::from(cadena) << 28 | (dir & 0xff) << 20 | dato);
    Ok(())
}

/// Las esperas que las tablas piden con direcciones reservadas.
fn pausa_de_tabla(dir: u32) -> bool {
    match dir {
        0xfe => espera::pausa_ms(50),
        0xfd => espera::pausa_ms(5),
        0xfc => espera::pausa_ms(1),
        0xfb => espera::pausa_us(50),
        0xfa => espera::pausa_us(5),
        0xf9 => espera::pausa_us(1),
        _ => return false,
    }
    true
}

fn elemento<'a>(archivo: &'a Archivo, id: u32, que: &str) -> Result<&'a [u8], Fallo> {
    archivo
        .elemento(id)
        .ok_or_else(|| Fallo::nuevo(Causa::FaltaFirmware, format!("el archivo de firmware no trae la tabla {que}")))
}

/// Una tabla de registros de la banda base.
fn cargar_registros(r: &mut Regs<Bus>, tabla: &[u8], rfe: u8, corte: u8) -> Result<(), Fallo> {
    recorrer(tabla, rfe, corte, |dir, dato| {
        if !pausa_de_tabla(dir) && dato != SALTAR {
            escribir(r, dir, dato);
        }
        Ok(())
    })?;
    r.comprobar("cargar una tabla de la banda base")
}

/// Parte de los registros de radio se le repiten al firmware, que los vuelve a
/// poner por su cuenta al recalibrar.
pub(crate) fn avisar_radio(r: &mut Regs<Bus>, par: &Parametros, ordenes: &mut Ordenes, cadena: u8, pares: &[u32]) -> Result<(), Fallo> {
    if pares.len() > PARES_POR_ORDEN * ORDENES_POR_CADENA {
        return Err(Fallo::protocolo(format!("la tabla de radio tiene {} registros para el firmware", pares.len())));
    }
    for (pagina, grupo) in pares.chunks(PARES_POR_ORDEN).enumerate() {
        let carga: Vec<u8> = grupo.iter().flat_map(|v| v.to_le_bytes()).collect();
        let orden = Orden {
            categoria: CATEGORIA_EXTERNA,
            clase: 0x8 + u32::from(cadena),
            funcion: pagina as u32,
            acuse_al_terminar: false,
        };
        ordenes.mandar(r, par, orden, &carga)?;
    }
    Ok(())
}

fn cargar_radio(
    r: &mut Regs<Bus>,
    par: &Parametros,
    archivo: &Archivo,
    ordenes: &mut Ordenes,
    cadena: u8,
    rfe: u8,
    corte: u8,
) -> Result<(), Fallo> {
    let chip = par.chip;
    let a = chip == Chip::R8852a;
    let tabla = archivo
        .radio(cadena)
        .ok_or_else(|| Fallo::nuevo(Causa::FaltaFirmware, format!("el firmware no trae la tabla de radio de la cadena {cadena}")))?;
    let mut para_el_firmware = Vec::new();
    recorrer(tabla, rfe, corte, |dir, dato| {
        // El 8852A entiende todas las esperas; los demás solo la larga.
        if a && pausa_de_tabla(dir) {
            return Ok(());
        }
        if !a && dir == 0xfe {
            espera::pausa_ms(50);
            return Ok(());
        }
        rf_escribir(r, chip, cadena, dir, TODO_RF, dato)?;
        if a || dir >= 0x100 {
            para_el_firmware.push(dir << 20 | dato);
        }
        Ok(())
    })?;
    r.comprobar("cargar una tabla de radio")?;
    avisar_radio(r, par, ordenes, cadena, &para_el_firmware)
}

/// Vuelve a contarle las tablas de radio a un firmware recién cambiado, sin tocar
/// los registros.
pub fn reavisar_radio(
    r: &mut Regs<Bus>,
    par: &Parametros,
    archivo: &Archivo,
    ordenes: &mut Ordenes,
    rfe: u8,
    corte: u8,
) -> Result<(), Fallo> {
    let a = par.chip == Chip::R8852a;
    for cadena in 0..cadenas(par.chip) {
        let tabla = archivo
            .radio(cadena)
            .ok_or_else(|| Fallo::nuevo(Causa::FaltaFirmware, format!("el firmware no trae la tabla de radio de la cadena {cadena}")))?;
        let mut para_el_firmware = Vec::new();
        recorrer(tabla, rfe, corte, |dir, dato| {
            if !(a && pausa_de_tabla(dir)) && (a || (dir >= 0x100 && dir != 0xfe)) {
                para_el_firmware.push(dir << 20 | dato);
            }
            Ok(())
        })?;
        avisar_radio(r, par, ordenes, cadena, &para_el_firmware)?;
    }
    Ok(())
}

/// Suelta y repone el reinicio de la banda base con sus puertos serie parados.
pub fn pulso_con_puertos(r: &mut Regs<Bus>, puertos: &[u32]) {
    for &p in puertos {
        poner_campo(r, p, 0x7000_0000, 0x7);
    }
    espera::pausa_us(1);
    poner_campo(r, 0x0704, 0x2, 1);
    poner_campo(r, 0x0704, 0x2, 0);
    for &p in puertos {
        poner_campo(r, p, 0x7000_0000, 0);
    }
    poner_campo(r, 0x0704, 0x2, 1);
}

/// Reinicia la banda base, con las puertas propias de cada chip.
pub fn reiniciar(r: &mut Regs<Bus>, chip: Chip) {
    const LAS_DOS: [(u32, u32); 2] = [(0x58dc, 0x5818), (0x78dc, 0x7818)];
    match chip {
        Chip::R8852a | Chip::R8852b => {
            for (a, b) in LAS_DOS {
                poner(r, a, 1 << 30);
                poner(r, b, 1 << 30);
            }
            if chip == Chip::R8852a {
                for v in [1, 0, 1] {
                    poner_campo(r, 0x0704, 0x2, v);
                }
            } else {
                pulso_con_puertos(r, &[0x1200, 0x3200]);
            }
            for (a, b) in LAS_DOS {
                quitar(r, a, 1 << 30);
                quitar(r, b, 1 << 30);
            }
        }
        Chip::R8852bt | Chip::R8851b => {
            let dos = chip == Chip::R8852bt;
            let cuantas = if dos { 2 } else { 1 };
            for (a, b) in LAS_DOS.into_iter().take(cuantas) {
                poner_campo(r, a, 0xc000_0000, 1);
                poner(r, b, 1 << 30);
            }
            pulso_con_puertos(r, if dos { &[0x1200, 0x3200] } else { &[0x1200] });
            for (a, b) in LAS_DOS.into_iter().take(cuantas) {
                poner_campo(r, a, 0xc000_0000, 3);
                quitar(r, b, 1 << 30);
            }
        }
        Chip::R8852c => pulso_con_puertos(r, &[0x1200, 0x3200]),
        Chip::R8922a | Chip::R8922d => {}
    }
}

/// Los conmutadores de antena que el 8852C y el 8851B manejan por patillas:
/// la tabla de qué se enciende según se envíe o se reciba.
fn patillas_de_antena(r: &mut Regs<Bus>, chip: Chip) {
    let bases: &[u32] = if chip == Chip::R8852c { &[0x5800, 0x7800] } else { &[0x5800] };
    for &b in bases {
        poner(r, b | 0x68, 0x2);
        quitar(r, b | 0x68, 0x4 | 0xe0);
        escribir(r, b | 0x80, 0x7777_7777);
        escribir(r, b | 0x84, 0x7777_7777);
    }
    escribir(r, 0x0334, u32::MAX);
    for d in [0x0338, 0x033c, 0x0340] {
        escribir(r, d, 0);
    }
    for &b in bases {
        // Dos bits por cada combinación de envío, recepción y conmutador.
        poner_campo(r, b | 0x68, 0xffff_0000, 0xa9a9);
    }
    if chip == Chip::R8852c {
        for d in [0x5894, 0x7894] {
            poner_campo(r, d, 0x00ff_ffff, 0x08_04_00);
        }
    }
}

/// Lo que cada chip ajusta en la banda base una vez cargadas sus tablas.
fn ajustes_del_chip(r: &mut Regs<Bus>, chip: Chip, corte: u8) {
    match chip {
        Chip::R8852a => {
            quitar(r, 0x0d7c, 0x2);
            quitar(r, 0x2d7c, 0x2);
            if corte <= 2 {
                poner(r, 0x000c, 0x1);
                escribir(r, 0x0dc0, 0x864f_a000);
                escribir(r, 0x0dc4, 0x43f);
                escribir(r, 0x0dc8, 0x7fff);
                poner(r, 0x0d84, 0x8000);
                poner(r, 0x58dc, 1 << 30);
                poner(r, 0x78dc, 1 << 30);
                poner(r, 0x0738, 0xf_0000);
            }
            poner_campo(r, 0x4404, 0x7c00, 0x1f);
            poner_campo(r, 0x440c, 0x7c00, 0x0c);
            poner_campo(r, 0x09a4, 0x1c, 0);
            poner(r, 0x0da4, 0x1);
        }
        Chip::R8852c => {
            poner(r, 0x0a10, 0x1);
            poner(r, 0x2a10, 0x1);
        }
        Chip::R8852b | Chip::R8852bt => {
            quitar(r, 0x0d7c, 0x2);
            quitar(r, 0x2d7c, 0x2);
        }
        Chip::R8851b => quitar(r, 0x0d7c, 0x2),
        Chip::R8922a | Chip::R8922d => {}
    }
    // Sin límites de potencia por estación todavía.
    for d in (0xd36c..=0xd568).step_by(4) {
        r.e32(d, 0);
    }
    if matches!(chip, Chip::R8852c | Chip::R8851b) {
        patillas_de_antena(r, chip);
    }
    if chip == Chip::R8851b {
        r.quitar32(0xd260, 0x20);
        r.poner32(0xd260, 0x40);
    }
}

/// El bloque que ejecuta las calibraciones: relojes, reinicio y su programa.
fn preparar_calibracion(r: &mut Regs<Bus>, chip: Chip, tabla: &[u8], rfe: u8, corte: u8) -> Result<(), Fallo> {
    poner(r, 0x0c60, 0x3);
    poner(r, 0x0c6c, 0x1);
    poner(r, 0x58ac, 1 << 27);
    if chip != Chip::R8851b {
        poner(r, 0x78ac, 1 << 27);
    }
    if matches!(chip, Chip::R8852b | Chip::R8852bt) {
        poner(r, 0x0c60, 0x2);
    }
    escribir(r, 0x8000, 0x8);
    let listo = espera::hasta(1_000, || {
        escribir(r, 0x8080, 0x4);
        espera::pausa_us(1);
        leer(r, 0x8080) == 0x4
    });
    r.comprobar("arrancar el bloque de calibración")?;
    if !listo {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "el bloque de calibración no contestó"));
    }
    cargar_registros(r, tabla, rfe, corte).con("cargar el programa de calibración")
}

/// Alimenta la banda base y la radio de cero y carga todas sus tablas.
/// Enciende la recepción por todas las cadenas que el chip tiene, con las
/// tasas de tantos flujos como cadenas.
pub fn camino_de_recepcion(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    if chip == Chip::R8852c {
        return camino_8852c(r);
    }
    let dos = cadenas(chip) == 2;
    let mapa = if dos { 3 } else { 1 };
    let flujos = u32::from(dos);
    poner_campo(r, 0x49c4, 0xf, mapa);
    poner_campo(r, 0x49c0, 0x0003_c000, mapa);
    poner_campo(r, 0x49c0, 0x003c_0000, mapa);
    poner_campo(r, 0x0d18, 0x300, flujos);
    poner_campo(r, 0x0d18, 0x0060_0000, flujos);
    poner_campo(r, 0x0d80, 0x3fc0, 4);
    poner_campo(r, 0x0d80, 0x0001_c000, flujos);
    poner_campo(r, 0x0d80, 0x0380_0000, flujos);
    if dos {
        for base in [0x12ac, 0x32ac] {
            poner_campo(r, base, 0xffff_fff0, 0x123_3312);
            poner_campo(r, base + 4, 0xfff, 0x333);
        }
    } else {
        poner_campo(r, 0x09a4, 0x1c, 0);
    }
    let reinicio = if dos { 0x78dc } else { 0x58dc };
    poner_campo(r, reinicio, 0xc000_0000, 1);
    poner_campo(r, reinicio, 0xc000_0000, 3);
    r.comprobar("elegir las cadenas de recepción")
}

/// El 8852C elige las cadenas en otros registros.
fn camino_8852c(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    poner_campo(r, 0x4978, 0xf, 3);
    poner_campo(r, 0x4974, 0x0003_c000, 3);
    poner_campo(r, 0x4974, 0x003c_0000, 3);
    // Dos flujos de HT, VHT y HE, y hasta ocho usuarios en HE.
    poner_campo(r, 0x0d18, 0x300, 1);
    poner_campo(r, 0x0d18, 0x0060_0000, 1);
    poner_campo(r, 0x0d80, 0x0001_c000, 1);
    poner_campo(r, 0x0d80, 0x0380_0000, 1);
    for d in [0x58dc, 0x78dc] {
        poner_campo(r, d, 0xc000_0000, 1);
        poner_campo(r, d, 0xc000_0000, 3);
    }
    poner_campo(r, 0x0d80, 0x3fc0, 8);
    r.comprobar("elegir las cadenas de recepción")
}

pub fn encender(
    r: &mut Regs<Bus>,
    par: &Parametros,
    archivo: &Archivo,
    ordenes: &mut Ordenes,
    rfe: u8,
    corte: u8,
) -> Result<(), Fallo> {
    let chip = par.chip;
    let banda_base = elemento(archivo, ELEMENTO_BB, "de la banda base")?;
    let calibracion = elemento(archivo, ELEMENTO_NCTL, "del bloque de calibración")?;
    mac::apagar_radio(r);
    mac::encender_radio(r);
    cargar_registros(r, banda_base, rfe, corte).con("cargar la banda base")?;
    reiniciar(r, chip);
    for cadena in 0..cadenas(chip) {
        cargar_radio(r, par, archivo, ordenes, cadena, rfe, corte)?;
    }
    ajustes_del_chip(r, chip, corte);
    preparar_calibracion(r, chip, calibracion, rfe, corte)
}
