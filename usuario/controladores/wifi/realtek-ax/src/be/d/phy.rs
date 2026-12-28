//! La banda base y la radio del 8922D. Sus registros van sin el corrimiento de
//! la banda base del 8922A, la radio tiene su propio puerto serie y las tablas
//! que trae el firmware son las de la variante analógica del chip. Con un solo
//! enlace la primera banda base usa las dos cadenas y la segunda queda
//! preparada y sin canal.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Con, Fallo};
use realtek_wifi::Regs;

use super::CID_7025;
use super::CID_7090;
use crate::archivo::{Archivo, ELEMENTO_BB, ELEMENTO_BB_GANANCIA, ELEMENTO_NCTL, recorrer};
use crate::banda_base::avisar_radio;
use crate::be::phy::{
    BARKER, CCK, Ganancias, canal_del_mac_comun, cargar_registros, elemento, envoltura_por_banda, ganancias,
    indice_de_canal, poner_ganancias, subcanal,
};
use crate::chip::Parametros;
use crate::efuse::Fabrica;
use crate::ordenes::{CATEGORIA_EXTERNA, Orden, Ordenes};
use crate::sintonia::Sintonia;
use crate::transporte::Bus;

const TODO_RF: u32 = 0xf_ffff;
/// El bit que marca los registros de radio de la ventana directa.
const DIRECTO: u32 = 1 << 16;
/// La distancia del segundo MAC al primero.
const MAC_1: u32 = 0x4000;

/// El puerto serie de la radio: escritura, dirección de lectura y estado.
const SERIE_DATO: u32 = 0x2_0370;
const SERIE_LEER: u32 = 0x2_0378;
const SERIE_ESTADO: u32 = 0x2_cf4c;
const SERIE_OCUPADO: u32 = 1 << 24 | 1 << 25;
const SERIE_LEIDO: u32 = 1 << 26;

/// Lo que se guarda del encendido para cada cambio de canal.
pub struct Banda {
    pub(super) ganancias: Ganancias,
    /// Las referencias de la potencia recibida que dejaron las tablas.
    base_ofdm: u32,
    pub(super) base_cck: u32,
    /// La compensación de potencia digital de la placa.
    compensacion: Vec<u8>,
    cid: u8,
    /// La temperatura de cada cadena cuando se enganchó el oscilador.
    termica: [u8; 2],
}

/// El mismo registro en la segunda banda base.
fn en_la_segunda(d: u32) -> u32 {
    match d >> 8 {
        0x204..=0x20f | 0x220..=0x22f | 0x240..=0x24f | 0x260..=0x26f | 0x2c0..=0x2c9 | 0x2e0..=0x2e8 | 0x2ee => {
            d + 0x1000
        }
        _ => d,
    }
}

fn en_las_dos(r: &mut Regs<Bus>, d: u32, mascara: u32, valor: u32) {
    r.poner_campo32(d, mascara, valor);
    r.poner_campo32(en_la_segunda(d), mascara, valor);
}

fn ventana(cadena: u8, dir: u32) -> u32 {
    0x3_e000 + u32::from(cadena) * 0x1000 + (dir & 0xff) * 4
}

fn serie_libre(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    if espera::hasta(30, || r.l32(SERIE_ESTADO) & SERIE_OCUPADO == 0) {
        Ok(())
    } else {
        Err(Fallo::nuevo(Causa::PlazoVencido, "el puerto serie de la radio sigue ocupado"))
    }
}

pub fn rf_leer(r: &mut Regs<Bus>, cadena: u8, dir: u32, mascara: u32) -> Result<u32, Fallo> {
    let mascara = mascara & TODO_RF;
    if dir & DIRECTO != 0 {
        return Ok(r.campo32(ventana(cadena, dir), mascara));
    }
    serie_libre(r)?;
    r.poner_campo32(SERIE_LEER, 0x7ff, u32::from(cadena) << 8 | (dir & 0xff));
    if !espera::hasta(30, || r.l32(SERIE_ESTADO) & SERIE_LEIDO != 0) {
        return Err(Fallo::nuevo(Causa::PlazoVencido, format!("la radio no contestó al leer {dir:#x}")));
    }
    Ok(r.campo32(SERIE_ESTADO, mascara))
}

pub fn rf_escribir(r: &mut Regs<Bus>, cadena: u8, dir: u32, mascara: u32, valor: u32) -> Result<(), Fallo> {
    let mascara = mascara & TODO_RF;
    if mascara == 0 {
        return Ok(());
    }
    if dir & DIRECTO != 0 {
        r.poner_campo32(ventana(cadena, dir), mascara, valor);
        return Ok(());
    }
    let dato = if mascara == TODO_RF {
        valor & TODO_RF
    } else {
        let v = rf_leer(r, cadena, dir, TODO_RF)?;
        (v & !mascara) | (valor.wrapping_shl(mascara.trailing_zeros()) & mascara)
    };
    serie_libre(r)?;
    r.e32(SERIE_DATO, u32::from(cadena) << 28 | (dir & 0xff) << 20 | dato);
    Ok(())
}

/// Los pasos de alimentación de la parte analógica que trae el firmware. Van
/// antes de la descarga. Cada uno es (acción, dónde, cadena, dirección,
/// máscara, valor).
pub fn afe(r: &mut Regs<Bus>, archivo: &Archivo) -> Result<(), Fallo> {
    const ELEMENTO_AFE: u32 = 27;
    let Some(tabla) = archivo.elemento(ELEMENTO_AFE) else { return Ok(()) };
    for paso in tabla.chunks_exact(24) {
        let palabra = |i: usize| {
            paso.get(4 * i..4 * i + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
        };
        let [accion, donde, clase, dir, mascara, valor] = [0, 1, 2, 3, 4, 5].map(palabra);
        // Solo las dos cadenas y lo común.
        if !matches!(clase, 0 | 1 | 5) {
            continue;
        }
        match accion {
            0 => {
                // 1 es la segunda banda base; 0 la primera y 2 a 5 el MAC y la
                // parte digital del convertidor.
                let dir = if donde == 1 { en_la_segunda(dir) } else { dir };
                if donde <= 5 && mascara != 0 && dir & 3 == 0 && dir < 0x4_0000 {
                    r.poner_campo32(dir, mascara, valor);
                }
            }
            1 => espera::pausa_us(u64::from(dir.min(100_000))),
            2 if mascara != 0 && dir & 3 == 0 && dir < 0x4_0000 => {
                // Si no llega a cambiar se sigue, como el fabricante.
                espera::hasta(10, || r.campo32(dir, mascara) == valor);
            }
            _ => {}
        }
    }
    r.comprobar("alimentar la parte analógica")
}

/// El bloque de calibración: sus puertas y relojes, la comprobación de que
/// contesta, su tabla y el ajuste que va después.
fn preparar_calibracion(r: &mut Regs<Bus>, tabla: &[u8], rfe: u8, corte: u8) -> Result<(), Fallo> {
    for d in [0x2_e464, 0x2_e564] {
        r.poner_campo32(d, 0x1800_0000, 0x3);
    }
    r.poner32(0x2_0c60, 1);
    r.poner32(0x2_0c6c, 1);
    r.poner32(0x2_e4ac, 1 << 27);
    r.poner32(0x2_e5ac, 1 << 27);
    r.e32(0x3_8000, 0x8);
    let listo = espera::hasta(100_000, || {
        r.e32(0x3_8080, 0x4);
        espera::pausa_us(10);
        r.l32(0x3_8080) == 0x4
    });
    if !listo {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "el bloque de calibración no arrancó"));
    }
    cargar_registros(r, tabla, rfe, corte, |d| d)?;
    r.poner_campo32(0x2_0c7c, 0x00e0_0000, 1);
    r.comprobar("preparar el bloque de calibración")
}

fn cargar_radio(
    r: &mut Regs<Bus>,
    par: &Parametros,
    archivo: &Archivo,
    ordenes: &mut Ordenes,
    cadena: u8,
    rfe: u8,
    corte_analogico: u8,
) -> Result<(), Fallo> {
    let tabla = archivo
        .radio(cadena)
        .ok_or_else(|| Fallo::nuevo(Causa::FaltaFirmware, format!("el firmware no trae la tabla de radio de la cadena {cadena}")))?;
    let mut para_el_firmware = Vec::new();
    recorrer(tabla, rfe, corte_analogico, |dir, dato| {
        if dir == 0xfe {
            espera::pausa_ms(50);
            return Ok(());
        }
        rf_escribir(r, cadena, dir, TODO_RF, dato)?;
        if dir >= 0x100 {
            para_el_firmware.push(dir << 20 | dato);
        }
        Ok(())
    })?;
    r.comprobar("cargar una tabla de radio")?;
    avisar_radio(r, par, ordenes, cadena, &para_el_firmware)
}

/// La compensación de la placa: la primera que valga para ella o para todas.
fn compensacion(archivo: &Archivo, rfe: u8) -> Vec<u8> {
    const ELEMENTO_COMPENSACION: u32 = 29;
    archivo.compensacion(ELEMENTO_COMPENSACION, rfe).map(<[u8]>::to_vec).unwrap_or_default()
}

/// Los ajustes de la banda base que van después de sus tablas, y el tipo de
/// placa que se le dice al firmware.
fn ajustes_de_banda_base(
    r: &mut Regs<Bus>,
    par: &Parametros,
    ordenes: &mut Ordenes,
    rfe: u8,
    cid: u8,
) -> Result<(), Fallo> {
    let orden = Orden { categoria: CATEGORIA_EXTERNA, clase: 0x2, funcion: 0x1b, acuse_al_terminar: false };
    ordenes.mandar(r, par, orden, &[rfe, 0, 0, 0])?;

    for banda in [0, MAC_1] {
        r.quitar32(0x1_1a40 + banda, 1 << 16);
        if cid == CID_7090 {
            r.poner32(0x1_1a64 + banda, 1 << 8);
        }
    }
    r.poner_campo32(0x2_1254, 0x800, 0);
    for bit in [0x400, 0x200, 0x100] {
        r.poner_campo32(0x2_1254, bit, 1);
    }
    r.poner_campo32(0x2_0518, 0x2000, 0);
    r.poner_campo32(0x2_051c, 1 << 31, 0);
    en_las_dos(r, 0x2_0920, 1 << 30, 1);
    r.comprobar("ajustar la banda base")
}

/// El tramo de conmutación de las bandas base: las dos cadenas para la primera.
fn repartir(r: &mut Regs<Bus>) {
    const CONMUTADOR: u32 = 0x2_0044;
    const TRAMO: u32 = 0x0fff_f000;
    const RELOJ: u32 = 0xc000_0000;
    r.poner_campo32(CONMUTADOR, 0x0018_0000, 0x3);
    r.poner_campo32(CONMUTADOR, TRAMO, 0xbbbb);
    espera::pausa_us(1);
    r.poner_campo32(CONMUTADOR, RELOJ, 0x3);
    r.poner_campo32(CONMUTADOR, TRAMO, 0x3bab);
    r.poner_campo32(CONMUTADOR, TRAMO, 0xebad);
    espera::pausa_us(1);
    r.poner_campo32(CONMUTADOR, RELOJ, 0);
    r.poner_campo32(CONMUTADOR, TRAMO, 0xeaad);
}

/// La banda de 2,4 GHz, para la primera, y sin reparto de envío entre las dos.
fn una_banda(r: &mut Regs<Bus>) {
    r.poner_campo32(0x2_0000, 0x2, 0);
    r.quitar32(0x1_1974, 0x3000_0000);
    r.quitar32(0x1_1974 + MAC_1, 0x3000_0000);
}

/// El sintetizador de la primera cadena solo: con un enlace basta.
fn sintetizador(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    rf_escribir(r, 0, 0x00, 0x2, 0)?;
    rf_escribir(r, 0, 0x05, TODO_RF, 0)?;
    rf_escribir(r, 0, 0xa0, 0xf, 0xf)?;
    rf_escribir(r, 1, 0xa0, 0xf, 0)?;
    rf_escribir(r, 0, 0x05, TODO_RF, 1)
}

/// Elige en las dos cadenas el primer juego de resultados de calibración, que
/// es el que el firmware escribe con el canal puesto.
fn juego_de_calibracion(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    for (cadena, coeficientes, lut) in [(0, 0x3_8104, 0x3_8154), (1, 0x3_8204, 0x3_8254)] {
        r.poner_campo32(coeficientes, 1 << 31, 1);
        r.poner_campo32(coeficientes, 0x003, 0);
        r.poner_campo32(coeficientes, 0x300, 0);
        for dir in [0x01, 0x1_0001] {
            rf_escribir(r, cadena, dir, 0xe_0000, 0x4)?;
        }
        r.poner_campo32(lut, 1 << 3, 0);
        r.poner_campo32(lut, 1 << 5, 0);
    }
    Ok(())
}

/// Los recortes de la radio que midió la fábrica: oscilador, termómetro y
/// polarización de los amplificadores.
fn recortes(r: &mut Regs<Bus>, capacidades: &[u8]) -> Result<(), Fallo> {
    let byte = |d: usize| capacidades.get(d).copied().unwrap_or(0xff);
    if byte(0x00) & 0x2 == 0 {
        for (cadena, d) in [(0, 0x5e), (1, 0x5f)] {
            rf_escribir(r, cadena, 0xb2, 0x7_c000, u32::from(byte(d) & 0x1f))?;
        }
    }
    // El termómetro: un signo y una magnitud; si falta alguno, ninguno vale.
    let termico = [byte(0x06), byte(0x32)];
    let grabado = termico.iter().all(|&v| v != 0xff);
    for (cadena, v) in (0u8..).zip(termico) {
        let vale = grabado && v & 0x3f < 16;
        rf_escribir(r, cadena, 0x42, 0x3_f800, if vale { u32::from(v & 0x7f) } else { 0 })?;
    }
    if byte(0x00) == 0xff {
        return Ok(());
    }
    for (cadena, pa, relleno) in [(0, 0x07, 0x08), (1, 0x33, 0x34)] {
        let (v, p) = (u32::from(byte(pa)), u32::from(byte(relleno)));
        rf_escribir(r, cadena, 0x60, 0x000f, v & 0xf)?;
        rf_escribir(r, cadena, 0x60, 0x0f00, v >> 4)?;
        rf_escribir(r, cadena, 0x60, 0x00f0, p & 0xf)?;
        rf_escribir(r, cadena, 0x60, 0xf000, p >> 4)?;
    }
    Ok(())
}

/// Las cadenas de envío y recepción de una banda base: las dos, con dos flujos.
fn caminos(r: &mut Regs<Bus>, segunda: bool) {
    let bb = |d: u32| if segunda { en_la_segunda(d) } else { d };
    let mac = if segunda { MAC_1 } else { 0 };
    for bit in [1 << 17, 1 << 18, 1 << 19] {
        r.poner_campo32(bb(0x2_09a4), bit, 0);
    }
    for (d, v) in [
        (0x1_1a00, 0x21c8_6900),
        (0x1_1a04, 0x00e4_e433),
        (0x1_1a08, 0x3939_0cc9),
        (0x1_1a10, 0x10cc_0000),
        (0x1_1a14, 0x0024_0393),
        (0x1_1a18, 0x201c_8600),
        (0x1_1b38, 0x0101_0cc9),
        (0x1_1b3c, 0x0004_0433),
    ] {
        r.e32(d + mac, v);
    }

    // Recepción por las dos cadenas y sus tablas de mapeo.
    r.poner_campo32(bb(0x2_4ef0), 0xf, 3);
    r.poner_campo32(bb(0x2_4eec), 0x0003_c000, 3);
    for (d, mascara, v) in [
        (0x2_6824, 0x3f00_0000, 8),
        (0x2_6828, 0x0000_003f, 4),
        (0x2_6828, 0x0000_0fc0, 3),
        (0x2_6828, 0x0003_f000, 7),
        (0x2_6828, 0x00fc_0000, 2),
        (0x2_6814, 0x0000_003f, 4),
        (0x2_6814, 0x00fc_0000, 2),
        (0x2_6818, 0x0000_003f, 0),
        (0x2_680c, 0x00fc_0000, 1),
        (0x2_6838, 0x00fc_0000, 0x6),
        (0x2_6838, 0x3f00_0000, 0xf),
        (0x2_683c, 0x0000_003f, 0x10),
        (0x2_683c, 0x0000_0fc0, 0xa),
        (0x2_683c, 0x0003_f000, 0x8),
        (0x2_683c, 0x00fc_0000, 0x14),
        (0x2_6840, 0x0000_003f, 0x14),
        (0x2_6834, 0x0003_f000, 0xc),
        (0x2_6834, 0x00fc_0000, 0xb),
        (0x2_6834, 0x3f00_0000, 0x14),
        (0x2_6838, 0x0000_003f, 0x2d),
    ] {
        r.poner_campo32(bb(d), mascara, v);
    }
}

/// Repone el lazo de potencia de las dos cadenas.
fn reiniciar_potencia(r: &mut Regs<Bus>) {
    for d in [0x2_250c, 0x2_260c] {
        r.poner_campo32(d, 1 << 16, 0);
        r.poner_campo32(d, 1 << 16, 1);
    }
}

/// Detiene el envío y el seguimiento mientras se cambia algo de una banda base.
/// Devuelve las colas que estaban abiertas.
fn detener(r: &mut Regs<Bus>, segunda: bool) -> u32 {
    const COLAS: u32 = 0x3_ffff;
    let mac = if segunda { MAC_1 } else { 0 };
    let abiertas = r.l32(0x1_0398 + mac);
    r.e32(0x1_0398 + mac, abiertas & !COLAS);
    r.quitar32(0x1_1440 + mac, 0x1);
    for d in [0x3_c000, 0x3_c100] {
        r.quitar32(d, 1 << 17);
        r.poner32(d, 1 << 17);
    }
    for d in [0x2_2510, 0x2_2610] {
        r.poner_campo32(if segunda { en_la_segunda(d) } else { d }, 1 << 3, 1);
    }
    espera::pausa_us(40);
    let reinicio = if segunda { en_la_segunda(0x2_0704) } else { 0x2_0704 };
    r.poner_campo32(reinicio, 0x2, 0);
    abiertas
}

fn seguir(r: &mut Regs<Bus>, segunda: bool, abiertas: u32) {
    let mac = if segunda { MAC_1 } else { 0 };
    // Los informes de recepción vuelven, con su resumen y su CRC.
    r.poner_campo32(0x9c30, 0xff, 3);
    r.e32(0x1_1440 + mac, 0x1 | 0x4 | 0x8 | 0x20 | 0x40);
    for d in [0x2_2510, 0x2_2610] {
        r.poner_campo32(if segunda { en_la_segunda(d) } else { d }, 1 << 3, 0);
    }
    let reinicio = if segunda { en_la_segunda(0x2_0704) } else { 0x2_0704 };
    r.poner_campo32(reinicio, 0x2, 1);
    r.e32(0x1_0398 + mac, abiertas);
}

/// Carga las tablas de la banda base y la radio y deja todo listo para
/// sintonizar. El firmware ya está en marcha y el MAC preparado.
#[allow(clippy::too_many_arguments)]
pub fn encender(
    r: &mut Regs<Bus>,
    par: &Parametros,
    archivo: &Archivo,
    ordenes: &mut Ordenes,
    fabrica: &Fabrica,
    corte: u8,
    corte_analogico: u8,
    cid: u8,
) -> Result<Banda, Fallo> {
    let rfe = fabrica.rfe;
    let banda_base = elemento(archivo, ELEMENTO_BB, "de la banda base")?;
    let ganancia = elemento(archivo, ELEMENTO_BB_GANANCIA, "de ganancias de recepción")?;
    let calibracion = elemento(archivo, ELEMENTO_NCTL, "del bloque de calibración")?;

    cargar_registros(r, banda_base, rfe, corte, |d| d).con("cargar la banda base")?;
    cargar_registros(r, banda_base, rfe, corte, en_la_segunda).con("cargar la segunda banda base")?;
    let ganancias = ganancias(r, ganancia, rfe, corte, 0)?;
    en_las_dos(r, 0x2_0cbc, 1 << 19, 0);
    en_las_dos(r, 0x2_0cbc, 1 << 19, 1);
    for cadena in 0..2 {
        cargar_radio(r, par, archivo, ordenes, cadena, rfe, corte_analogico)?;
    }

    ajustes_de_banda_base(r, par, ordenes, rfe, cid)?;
    repartir(r);
    una_banda(r);
    let base_ofdm = r.campo32(0x2_40c8, 0xff00_0000);
    let base_cck = r.campo32(0x2_6084, 0xff);

    // Las potencias por estación: ni camino propio ni tope. En el 7025 cada
    // escritura se vacía leyendo su espejo.
    for i in 0..64u32 {
        for (d, espejo) in [(0x1_c800 + 4 * i, 0x1_c000 + 4 * i), (0x1_c000 + 4 * i, 0x1_c800 + 4 * i)] {
            if cid == CID_7025 {
                let v = r.l32(espejo);
                r.e32(espejo, v);
            }
            r.e32(d, 0);
        }
    }
    envoltura_por_banda(r);

    // Ajuste de la radio antes del bloque de calibración.
    for cadena in 0..2 {
        let v = rf_leer(r, cadena, 0xb9, 0xf000)?;
        rf_escribir(r, cadena, 0xb9, 0xf000, v)?;
        rf_escribir(r, cadena, 0xc2, 1 << 19, 1)?;
    }
    preparar_calibracion(r, calibracion, rfe, corte)?;
    recortes(r, &fabrica.capacidades).con("ajustar los amplificadores")?;

    for segunda in [false, true] {
        let abiertas = detener(r, segunda);
        caminos(r, segunda);
        reiniciar_potencia(r);
        seguir(r, segunda, abiertas);
    }
    recepcion_junto_al_bluetooth(r);
    r.comprobar("encender la banda base y la radio")?;
    Ok(Banda { ganancias, base_ofdm, base_cck, compensacion: compensacion(archivo, rfe), cid, termica: [0; 2] })
}

/// Por dónde entra lo que el Bluetooth concede a la recepción: las dos cadenas
/// por su camino compartido, en las dos bandas base. El reparto de la antena lo
/// lleva el firmware.
fn recepcion_junto_al_bluetooth(r: &mut Regs<Bus>) {
    r.poner_campo32(0x2_010c, 0x00f, 0x3);
    r.poner_campo32(0x2_010c, 0xf00, 0x3);
    r.poner_campo32(0x2_079c, 0xf00, 0);
    r.poner_campo32(en_la_segunda(0x2_079c), 0xf00, 0);
}

/// La corrección de la ganancia de recepción grabada en la fábrica para este
/// canal: un tramo por parte de la banda, cada uno partido en dos mitades.
fn correccion(f: &Fabrica, cadena: usize, indice: usize, central: u8) -> i32 {
    let primera = match cadena {
        0 => &f.ganancia_rx,
        _ => &f.ganancia_rx_b,
    };
    // Vienen con bit de signo y magnitud; sin grabar, la primera mitad vale
    // cero y la segunda, lo de la primera.
    let en = |tabla: &[u8; 13], sin_grabar: i32| -> i32 {
        match tabla.get(indice).copied().unwrap_or(0xff) {
            0xff => sin_grabar,
            t => i32::from(if t & 0x80 != 0 { (t ^ 0x7f).wrapping_add(1) } else { t } as i8),
        }
    };
    let uno = en(primera, 0);
    let dos = f.ganancia_rx_segunda.get(cadena).map_or(uno, |t| en(t, uno));
    // Los canales que caen en cada mitad y el que está en medio.
    let (bajo, fin_bajo, alto, fin_alto, medio) = match indice {
        0 | 1 => (1, 7, 8, 14, 0),
        2 => (36, 48, 52, 64, 50),
        3 => (100, 120, 124, 144, 122),
        4 => (149, 161, 165, 177, 163),
        _ => {
            let base = 1 + 32 * (indice as u32 - 5);
            (base, base + 12, base + 16, base + 28, base + 14)
        }
    };
    let c = u32::from(central);
    if c == medio {
        (uno + dos) >> 1
    } else if (bajo..=fin_bajo).contains(&c) {
        uno
    } else if (alto..=fin_alto).contains(&c) {
        dos
    } else {
        0
    }
}

fn indice_de_ganancia(s: &Sintonia) -> usize {
    if s.seis {
        5 + usize::from(s.central.saturating_sub(1) / 32).min(7)
    } else if !s.cinco {
        1
    } else if s.central <= 64 {
        2
    } else if s.central <= 144 {
        3
    } else {
        4
    }
}

impl Banda {
    /// Lo que la fábrica corrige en este canal y cadena: el valor que lleva
    /// OFDM y, en 2,4 GHz, lo que se le quita a CCK.
    pub(super) fn correcciones(&self, f: &Fabrica, cadena: usize, s: &Sintonia) -> (u8, Option<i8>) {
        let ofdm = correccion(f, cadena, indice_de_ganancia(s), s.central).wrapping_add(self.base_ofdm as i32);
        let cck = (!s.cinco).then(|| -correccion(f, cadena, 0, s.central) as i8);
        (ofdm as u8, cck)
    }
}

fn ganancia_de_fabrica(r: &mut Regs<Bus>, b: &Banda, f: &Fabrica, s: &Sintonia) {
    for (cadena, ofdm, rpl) in [(0, 0x2_40c8, 0x2_420c), (1, 0x2_44c8, 0x2_460c)] {
        let (v, cck) = b.correcciones(f, cadena, s);
        if let Some(cck) = cck {
            r.poner_campo32(0x2_60a0, 0x3f, i32::from(cck) as u32);
        }
        r.poner_campo32(ofdm, 0xff00_0000, u32::from(v));
        r.poner_campo32(rpl, 0x0ffc, 0);
    }
}

/// El filtro de CCK: el del canal 14, el de la norma de Estados Unidos y el de
/// las demás.
const FILTRO_14: [u32; 8] = [0x3b13ff, 0x1c42de, 0xfdb0ad, 0xf60f6e, 0xfd8f92, 0x02d011, 0x01c02c, 0xfff00a];
const FILTRO_FCC: [u32; 8] = [0x39a3bc, 0x2aa339, 0x15b202, 0x0550c7, 0xfe0009, 0xfd7fd3, 0xfeffe2, 0xffeff8];
const FILTRO: [u32; 8] = [0x3d23ff, 0x29b354, 0x0fc1c8, 0xfdb053, 0xf86f9a, 0xfaef92, 0xfe5fcc, 0xffdff5];

fn canal_del_mac(r: &mut Regs<Bus>, s: &Sintonia) {
    canal_del_mac_comun(r, s, 0);
    let sifs = match s.ancho {
        0 => 0x82,
        1 => 0x84,
        _ => 0x8a,
    };
    r.poner_campo32(0x1_0370, 0x00ff_0000, sifs);
    // En 2,4 GHz los agregados duran menos.
    let duracion = if s.cinco { 0xa4 } else { 0x8c };
    r.poner_campo32(0x1_0810, 0xff00_0000, duracion);
}

/// Qué se descuenta en el borde de la banda según el primario: un bit por
/// ancho.
fn borde_de_banda(s: &Sintonia) -> u32 {
    let p = s.primario;
    if s.seis {
        0
    } else if !s.cinco {
        match p {
            1 | 13 => 0x3,
            5 | 9 => 0x2,
            _ => 0,
        }
    } else {
        match p {
            36 | 64 | 100 => 0xf,
            40 | 60 | 104 => 0xe,
            41..=59 | 108 | 112 => 0xc,
            113..=131 => 0x8,
            _ => 0,
        }
    }
}

fn canal_de_banda_base(r: &mut Regs<Bus>, b: &Banda, f: &Fabrica, s: &Sintonia, fcc: bool) {
    let dos = !s.cinco;
    let banda_2 = u32::from(dos);
    r.poner_campo32(0x2_4160, 1 << 26, banda_2);
    r.poner_campo32(0x2_4560, 1 << 26, banda_2);
    r.poner_campo32(0x2_0700, 1 << 5, banda_2);
    let mhz = u32::from(s.centro_mhz).max(1);
    r.poner_campo32(0x2_4ee8, 0x1fff, mhz);
    r.poner_campo32(0x2_4ef4, 0xffff, ((1 << 27) + mhz / 2) / mhz);
    r.poner_campo32(0x2_0734, 0x00ff_0000, indice_de_canal(s, s.primario));
    poner_ganancias(r, &b.ganancias, s, 0);
    ganancia_de_fabrica(r, b, f, s);
    if dos {
        let filtro = match (s.central, fcc) {
            (14, _) => &FILTRO_14,
            (_, true) => &FILTRO_FCC,
            _ => &FILTRO,
        };
        for (i, &v) in (0u32..).zip(filtro) {
            r.poner_campo32(0x2_4880 + 4 * i, 0x00ff_ffff, v);
        }
    }

    // El ancho.
    let (de_20, ..) = subcanal(s);
    r.poner_campo32(0x2_4ee4, 0x70, u32::from(s.ancho));
    r.poner_campo32(0x2_4ee4, 0x0f, if s.ancho == 0 { 0 } else { de_20 });
    let filtro = u32::from(s.ancho) + 2;
    r.poner_campo32(0x2_0410, 0x3800_0000, filtro);
    r.poner_campo32(0x2_040c, 0x0070_0000, filtro);
    r.poner_campo32(0x2_040c, 0x0380_0000, filtro);

    // Los recortes de picos y el borde de la banda.
    r.poner_campo32(0x2_483c, 0x000f_8000, 0x8);
    r.poner_campo32(0x2_483c, 0x01f0_0000, if dos { 0x18 } else { 0x14 });
    r.poner_campo32(0x2_483c, 0x3e00_0000, 0x8);
    let borde_a_mano = dos && ((s.primario == 13 && s.ancho == 0) || (s.primario == 11 && s.ancho == 1));
    r.poner_campo32(0x2_483c, 1 << 30, u32::from(borde_a_mano));
    let borde = borde_de_banda(s);
    for (bit, mascara) in [(0, 1 << 29), (1, 1 << 30), (2, 1 << 31)] {
        r.poner_campo32(0x1_1acc, mascara, borde >> bit & 1);
    }
    r.poner_campo32(0x1_1ad0, 1, borde >> 3 & 1);

    if dos {
        let i = usize::from(s.primario.saturating_sub(1)).min(13);
        r.poner_campo32(0x2_608c, 0x7_ffff, BARKER.get(i).copied().unwrap_or(0));
        r.poner_campo32(0x2_6090, 0x7_ffff, CCK.get(i).copied().unwrap_or(0));
    }
    if b.cid == CID_7025 {
        r.poner_campo32(0x2_668c, 0x0003_fe00, if s.ancho >= 2 { 0x1f5 } else { 0x1e2 });
    }
    reiniciar_potencia(r);
}

/// El canal en el sintetizador de la primera cadena.
fn canal_de_radio(r: &mut Regs<Bus>, s: &Sintonia) -> Result<(), Fallo> {
    let mut valor = u32::from(s.central);
    if s.seis {
        valor |= 0x3 << 16;
    } else if s.cinco {
        valor |= 0x1 << 16 | 0x1 << 8;
    }
    valor |= u32::from(s.ancho) << 10;
    rf_escribir(r, 0, 0x05, TODO_RF, 0)?;
    rf_escribir(r, 0, 0x00, TODO_RF, 0x30000)?;
    rf_escribir(r, 0, 0x18, TODO_RF, valor)?;
    espera::pausa_us(400);
    rf_escribir(r, 0, 0x05, TODO_RF, 1)?;
    rf_escribir(r, 0, 0x1_0018, TODO_RF, valor)
}

/// La compensación digital de la placa: las siete palabras comunes y las quince
/// del tramo y la cadena. El elemento viene en tres formas, según su largo.
pub(super) fn compensacion_digital(r: &mut Regs<Bus>, b: &Banda, s: &Sintonia) {
    // Tramos: 2,4 GHz; 5 bajo; 5 alto y 6 bajo; 6 medio; 6 alto.
    let tramo: usize = match (s.cinco, s.seis, s.central) {
        (false, _, _) => 0,
        (true, false, ..=148) => 1,
        (true, false, _) => 2,
        (true, true, ..=64) => 2,
        (true, true, 65..=192) => 3,
        (true, true, _) => 4,
    };
    let datos = &b.compensacion;
    let palabra = |i: usize| datos.get(4 * i..4 * i + 4).and_then(|v| v.try_into().ok()).map(u32::from_le_bytes);
    for cadena in 0..2usize {
        // En palabras: (comunes, propias) para dos flujos.
        let conjunto = (5 + tramo) * 2 + cadena;
        let (comunes, propias) = match datos.len() / 4 {
            314 => (7, 14 + conjunto * 15),
            307 => (0, 7 + conjunto * 15),
            440 => (conjunto * 22, conjunto * 22 + 7),
            _ => return,
        };
        let base = 0x2_e028 + 0x100 * cadena as u32;
        let lugares = (comunes..comunes + 7).chain(propias..propias + 15);
        for (k, i) in (0u32..).zip(lugares) {
            if let Some(v) = palabra(i) {
                r.e32(base + 4 * k, v);
            }
        }
    }
}

/// Pone el canal: MAC, banda base y radio, con el envío detenido. `fcc` dice si
/// en 2,4 GHz rige la norma de Estados Unidos.
pub fn sintonizar(r: &mut Regs<Bus>, b: &Banda, f: &Fabrica, s: &Sintonia, fcc: bool) -> Result<(), Fallo> {
    r.e32(0x2_0000, 0);
    repartir(r);
    sintetizador(r)?;
    espera::pausa_ms(1);
    let abiertas = detener(r, false);
    canal_del_mac(r, s);
    canal_de_banda_base(r, b, f, s, fcc);
    let radio = canal_de_radio(r, s);
    seguir(r, false, abiertas);
    radio?;
    repartir(r);
    compensacion_digital(r, b, s);
    una_banda(r);
    espera::pausa_us(1);
    sintetizador(r)?;
    juego_de_calibracion(r)?;
    r.comprobar("sintonizar el canal")
}

/// Quita (o repone) lo que corrige el envío y la recepción del canal
/// calibrado: el lazo de potencia y las dos correcciones I/Q. Al recorrer otros
/// canales no valen. `guardadas` son las del envío mientras están quitadas.
pub fn compensaciones(r: &mut Regs<Bus>, activas: bool, guardadas: &mut Option<[u32; 2]>) -> Result<(), Fallo> {
    if activas != guardadas.is_some() {
        return Ok(());
    }
    let mut envio = guardadas.unwrap_or_default();
    for (cadena, guardada) in (0u32..).zip(envio.iter_mut()) {
        let paso = 0x100 * cadena;
        let (promedio, seguimiento, lazo) = (0x2_25cc + paso, 0x2_2534 + paso, 0x2_2510 + paso);
        let (filtros, iq_envio, iq_recepcion) = (0x3_8124 + paso, 0x3_8138 + paso, 0x3_813c + paso);
        if activas {
            r.poner_campo32(promedio, 0x1c0, 0x4);
            r.quitar32(seguimiento, 1 << 22);
            r.poner32(seguimiento, 1 << 22);
            r.quitar32(lazo, 0xf);
            r.poner_campo32(lazo, 0xf, 0x3);
            r.poner32(filtros, 1 << 8 | 1);
            r.e32(iq_envio, *guardada);
            r.e32(iq_recepcion, 0x4000_0000);
        } else {
            r.quitar32(promedio, 0x1c0);
            r.quitar32(seguimiento, 1 << 22);
            r.quitar32(lazo, 0xf);
            r.quitar32(filtros, 1 << 8 | 1);
            *guardada = r.l32(iq_envio);
            r.e32(iq_envio, 0x4000_0002);
            r.e32(iq_recepcion, 0x4000_0002);
        }
    }
    *guardadas = (!activas).then_some(envio);
    r.comprobar("cambiar las correcciones del canal")
}

/// El termómetro de la radio de una cadena.
fn termometro(r: &mut Regs<Bus>, cadena: u8) -> Result<u8, Fallo> {
    for v in [1, 0, 1] {
        rf_escribir(r, cadena, 0x42, 1 << 19, v)?;
    }
    espera::pausa_us(200);
    Ok(rf_leer(r, cadena, 0x42, 0xff)? as u8)
}

impl Banda {
    /// Se llama cada tanto: si la radio cambió mucho de temperatura, vuelve a
    /// enganchar el oscilador de la cadena que lo lleva. Contesta si lo hizo.
    pub fn seguir_oscilador(&mut self, r: &mut Regs<Bus>) -> Result<bool, Fallo> {
        const UMBRAL: u8 = 16;
        let mut cambio = false;
        for (cadena, antes) in (0u8..).zip(self.termica) {
            cambio |= termometro(r, cadena)?.abs_diff(antes) >= UMBRAL;
        }
        if !cambio {
            return Ok(false);
        }
        // Con un solo enlace el oscilador es el de la primera cadena.
        let canal = rf_leer(r, 0, 0x18, TODO_RF)?;
        let reinicio = rf_leer(r, 0, 0x05, TODO_RF)?;
        rf_escribir(r, 0, 0x00, TODO_RF, 0x1_0000)?;
        rf_escribir(r, 0, 0x05, TODO_RF, 0)?;
        rf_escribir(r, 0, 0xd3, 1 << 8, 1)?;
        rf_escribir(r, 0, 0x18, TODO_RF, canal)?;
        rf_escribir(r, 0, 0xd3, 1 << 8, 0)?;
        espera::pausa_us(400);
        rf_escribir(r, 0, 0x05, TODO_RF, reinicio)?;
        for (cadena, t) in (0u8..).zip(self.termica.iter_mut()) {
            *t = termometro(r, cadena)?;
        }
        r.comprobar("volver a enganchar el oscilador")?;
        Ok(true)
    }
}
