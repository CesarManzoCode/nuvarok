//! La banda base y la radio de los 802.11be: sus registros, las tablas que
//! trae el archivo de firmware, lo que se ajusta al encender y el cambio de
//! canal. El chip tiene dos bandas base; con un solo enlace la primera usa las
//! dos cadenas y la segunda queda preparada y sin canal, y con dos enlaces
//! cada una lleva el suyo con una cadena.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Con, Fallo};
use realtek_wifi::Regs;

use crate::archivo::{Archivo, ELEMENTO_BB, ELEMENTO_BB_GANANCIA, ELEMENTO_NCTL, recorrer};
use crate::banda_base::avisar_radio;
use crate::chip::Parametros;
use crate::efuse::Fabrica;
use crate::encendido::{xtal, xtal_leer};
use crate::ordenes::Ordenes;
use crate::sintonia::Sintonia;
use crate::transporte::Bus;

/// Donde empiezan los registros de la banda base.
const BASE: u32 = 0x2_0000;
const TODO_RF: u32 = 0xf_ffff;
/// El bit que marca los registros de radio de la ventana directa.
const DIRECTO: u32 = 1 << 16;
/// Un dato de la tabla que dice que ese registro no se toca.
const SALTAR: u32 = 0xbabe_cafe;

pub fn leer(r: &mut Regs<Bus>, d: u32) -> u32 {
    r.l32(BASE + d)
}

pub fn escribir(r: &mut Regs<Bus>, d: u32, valor: u32) {
    r.e32(BASE + d, valor);
}

fn poner(r: &mut Regs<Bus>, d: u32, bits: u32) {
    r.poner32(BASE + d, bits);
}

fn quitar(r: &mut Regs<Bus>, d: u32, bits: u32) {
    r.quitar32(BASE + d, bits);
}

pub fn poner_campo(r: &mut Regs<Bus>, d: u32, mascara: u32, valor: u32) {
    r.poner_campo32(BASE + d, mascara, valor);
}

fn campo(r: &mut Regs<Bus>, d: u32, mascara: u32) -> u32 {
    r.campo32(BASE + d, mascara)
}

/// El mismo registro en la segunda banda base.
fn en_la_segunda(d: u32) -> u32 {
    match d >> 8 {
        0x04..=0x0f | 0x20..=0x2b | 0x40..=0x4f | 0x60..=0x6f | 0xe4..=0xe5 | 0xe8..=0xed => d + 0x1000,
        _ => d,
    }
}

/// El registro de la banda base `banda` que en la primera está en `d`.
fn en_la_banda(banda: u8, d: u32) -> u32 {
    if banda == 1 { en_la_segunda(d) } else { d }
}

/// Las dos bandas base en uso, cada una con su canal y su cadena (la 0 con la
/// A y la 1 con la B): cuál se sintoniza y el ancho de cada una.
#[derive(Clone, Copy)]
pub struct Reparto {
    pub banda: u8,
    pub anchos: [u8; 2],
}

/// Un campo que se escribe en las dos bandas base.
fn en_las_dos(r: &mut Regs<Bus>, d: u32, mascara: u32, valor: u32) {
    poner_campo(r, d, mascara, valor);
    poner_campo(r, en_la_segunda(d), mascara, valor);
}

fn ventana(cadena: u8, dir: u32) -> u32 {
    0xe000 + u32::from(cadena) * 0x1000 + (dir & 0xff) * 4
}

/// Espera a que el puerto serie de una cadena quede libre.
fn serie_libre(r: &mut Regs<Bus>, estado: u32) -> Result<(), Fallo> {
    if espera::hasta(3_800, || leer(r, estado) & (1 << 29) == 0) {
        Ok(())
    } else {
        Err(Fallo::nuevo(Causa::PlazoVencido, "el puerto serie de la radio sigue ocupado"))
    }
}

pub fn rf_leer(r: &mut Regs<Bus>, cadena: u8, dir: u32, mascara: u32) -> Result<u32, Fallo> {
    let mascara = mascara & TODO_RF;
    if dir & DIRECTO != 0 {
        return Ok(campo(r, ventana(cadena, dir), mascara));
    }
    let paso = u32::from(cadena) * 0x100;
    let (orden, estado) = (0x2adc + paso, 0x2c24 + paso);
    poner_campo(r, orden, 0x7, 1);
    serie_libre(r, estado)?;
    poner_campo(r, orden, 0xff0, dir & 0xff);
    poner_campo(r, orden, 0x4, 1);
    espera::pausa_us(2);
    let hecho = espera::hasta(3_800, || leer(r, estado) & (1 << 31) != 0);
    let valor = campo(r, estado, mascara);
    poner_campo(r, orden, 0x3, 0);
    if !hecho {
        return Err(Fallo::nuevo(Causa::PlazoVencido, format!("la radio no contestó al leer {dir:#x}")));
    }
    Ok(valor)
}

pub fn rf_escribir(r: &mut Regs<Bus>, cadena: u8, dir: u32, mascara: u32, valor: u32) -> Result<(), Fallo> {
    let mascara = mascara & TODO_RF;
    if mascara == 0 {
        return Ok(());
    }
    if dir & DIRECTO != 0 {
        poner_campo(r, ventana(cadena, dir), mascara, valor);
        return Ok(());
    }
    let dato = if mascara == TODO_RF {
        valor & TODO_RF
    } else {
        let v = rf_leer(r, cadena, dir, TODO_RF)?;
        (v & !mascara) | (valor.wrapping_shl(mascara.trailing_zeros()) & mascara)
    };
    let paso = u32::from(cadena) * 0x100;
    serie_libre(r, 0x2c24 + paso)?;
    escribir(r, 0x2ae0 + paso, (dir & 0xff) | dato << 8);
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

pub(crate) fn elemento<'a>(archivo: &'a Archivo, id: u32, que: &str) -> Result<&'a [u8], Fallo> {
    archivo
        .elemento(id)
        .ok_or_else(|| Fallo::nuevo(Causa::FaltaFirmware, format!("el archivo de firmware no trae la tabla {que}")))
}

/// Escribe una tabla de registros; `en` dice en qué dirección está cada uno.
pub(crate) fn cargar_registros(
    r: &mut Regs<Bus>,
    tabla: &[u8],
    rfe: u8,
    corte: u8,
    en: impl Fn(u32) -> u32,
) -> Result<(), Fallo> {
    recorrer(tabla, rfe, corte, |dir, dato| {
        if !pausa_de_tabla(dir) && dato != SALTAR {
            r.e32(en(dir), dato);
        }
        Ok(())
    })?;
    r.comprobar("cargar una tabla de la banda base")
}

/// La tabla de ganancias de recepción de la placa: (qué es, cuatro valores).
pub struct Ganancias(Vec<(u32, u32)>);

impl Ganancias {
    pub(crate) fn entradas(&self) -> &[(u32, u32)] {
        &self.0
    }
}

/// `base` es donde empiezan los registros que la tabla escribe directos.
pub(crate) fn ganancias(r: &mut Regs<Bus>, tabla: &[u8], rfe: u8, corte: u8, base: u32) -> Result<Ganancias, Fallo> {
    let mut v = Vec::new();
    recorrer(tabla, rfe, corte, |dir, dato| {
        if dir >> 24 == 15 {
            r.e32(base + (dir & 0xf_ffff), dato);
        } else {
            v.push((dir, dato));
        }
        Ok(())
    })?;
    Ok(Ganancias(v))
}

/// Los registros de las ganancias de la primera cadena (la segunda está 0x400
/// más allá): (en 2,4 GHz, en 5 y 6 GHz), con su máscara.
type Sitios = ((u32, u32), (u32, u32));
const ALTA: u32 = 0xff00_0000;
const LNA: [Sitios; 7] = [
    ((0x409c, 0xff00), (0x406c, 0xff)),
    ((0x409c, ALTA), (0x406c, 0x00ff_0000)),
    ((0x40a0, 0xff00), (0x4070, 0xff)),
    ((0x40a0, ALTA), (0x4070, 0x00ff_0000)),
    ((0x40a4, 0xff00), (0x4074, 0xff)),
    ((0x40a4, ALTA), (0x4074, 0x00ff_0000)),
    ((0x40a8, 0xff00), (0x4078, 0xff)),
];
const TIA: [Sitios; 2] = [((0x4054, 0x07fc_0000), (0x4054, 0x1ff)), ((0x4058, 0x1ff), (0x4054, 0x0003_fe00))];
const LNA_OP1DB: [Sitios; 7] = [
    ((0x40ac, 0xff00), (0x4078, ALTA)),
    ((0x40ac, 0x00ff_0000), (0x407c, 0xff)),
    ((0x40ac, ALTA), (0x407c, 0xff00)),
    ((0x40b0, 0xff), (0x407c, 0x00ff_0000)),
    ((0x40b0, 0xff00), (0x407c, ALTA)),
    ((0x40b0, 0x00ff_0000), (0x4080, 0xff)),
    ((0x40b0, ALTA), (0x4080, 0xff00)),
];
const TIA_LNA_OP1DB: [Sitios; 8] = [
    ((0x40b4, 0x00ff_0000), (0x4080, ALTA)),
    ((0x40b4, ALTA), (0x4084, 0xff)),
    ((0x40b8, 0xff), (0x4084, 0xff00)),
    ((0x40b8, 0xff00), (0x4084, 0x00ff_0000)),
    ((0x40b8, 0x00ff_0000), (0x4084, ALTA)),
    ((0x40b8, ALTA), (0x4088, 0xff)),
    ((0x40bc, 0xff), (0x4088, 0xff00)),
    ((0x40bc, 0xff00), (0x4088, 0x00ff_0000)),
];
/// Las compensaciones de la potencia recibida por ancho: 20, 40, 80 y 160 MHz.
const RPL: [&[(u32, u32)]; 4] = [
    &[(0x41f0, 0xff00)],
    &[(0x41f0, 0x00ff_0000), (0x41f0, ALTA)],
    &[(0x41f4, 0xff), (0x41f4, 0xff00), (0x41f4, 0x00ff_0000), (0x41f4, ALTA)],
    &[
        (0x41e8, 0xff00),
        (0x41e8, 0x00ff_0000),
        (0x41e8, ALTA),
        (0x41ec, 0xff),
        (0x41ec, 0xff00),
        (0x41ec, 0x00ff_0000),
        (0x41ec, ALTA),
        (0x41f0, 0xff),
    ],
];

/// El tramo de banda de las tablas de ganancia: 0 para 2,4 GHz, 1 a 3 para 5 y
/// 4 a 11 para 6.
pub(crate) fn tramo(s: &Sintonia) -> u32 {
    if s.seis {
        4 + u32::from(s.central.saturating_sub(1) / 32).min(7)
    } else if !s.cinco {
        0
    } else if s.central <= 64 {
        1
    } else if s.central <= 144 {
        2
    } else {
        3
    }
}

pub(crate) fn poner_ganancias(r: &mut Regs<Bus>, g: &Ganancias, s: &Sintonia, base: u8) {
    let banda = tramo(s);
    // Un juego para 20 y 40 MHz y otro para los anchos mayores.
    let ancho = u32::from(s.ancho >= 2);
    for &(que, dato) in &g.0 {
        let (tipo, camino) = (que & 0xff, (que >> 8) & 0xf);
        let (bw, gb, clase) = ((que >> 12) & 0xf, (que >> 16) & 0xff, que >> 24);
        if bw >= 2 || gb != banda || camino >= 2 {
            continue;
        }
        let paso = camino * 0x400;
        let bytes = dato.to_le_bytes();
        let (sitios, desde, cuantos): (&[Sitios], usize, usize) = match (clase, tipo) {
            (1, _) => {
                let (bw, sub) = ((tipo >> 4) as usize, tipo & 0xf);
                let desde = if bw == 3 && sub != 0 { 4 } else { 0 };
                if let Some(sitios) = RPL.get(bw) {
                    for (&(d, m), &v) in sitios.iter().skip(desde).take(4).zip(&bytes) {
                        poner_campo(r, en_la_banda(base, d + paso), m, u32::from(v));
                    }
                }
                continue;
            }
            (0 | 3, _) if bw != ancho => continue,
            (0, 0) => (&LNA, 0, 4),
            (0, 1) => (&LNA, 4, 3),
            (0, 2) => (&TIA, 0, 2),
            (3, 0) => (&LNA_OP1DB, 0, 4),
            (3, 1) => (&LNA_OP1DB, 4, 3),
            (3, 2) => (&TIA_LNA_OP1DB, 0, 4),
            (3, 3) => (&TIA_LNA_OP1DB, 4, 4),
            _ => continue,
        };
        for (&(baja, alta), &v) in sitios.iter().skip(desde).take(cuantos).zip(&bytes) {
            let (d, m) = if s.cinco { alta } else { baja };
            poner_campo(r, en_la_banda(base, d + paso), m, u32::from(v));
        }
    }
}

/// La corrección de la ganancia de recepción grabada en la fábrica.
fn ganancia_de_fabrica(r: &mut Regs<Bus>, f: &Fabrica, s: &Sintonia) {
    let todos = f.ganancia_rx.iter().chain(&f.ganancia_rx_b);
    if todos.clone().all(|&v| v == 0xff) || todos.clone().all(|&v| v == 0) {
        return;
    }
    // Vienen con bit de signo y magnitud.
    let en = |tabla: &[u8; 13], i: usize| -> i32 {
        let t = tabla.get(i).copied().unwrap_or(0);
        i32::from(if t & 0x80 != 0 { (t ^ 0x7f).wrapping_add(1) } else { t } as i8)
    };
    let indice = match tramo(s) {
        0 => 1,
        t => t as usize + 1,
    };
    for (camino, tabla) in [&f.ganancia_rx, &f.ganancia_rx_b].into_iter().enumerate() {
        if !s.cinco {
            let mut v = -en(tabla, 0);
            let resto = v & 0x3;
            let sesgo = if resto != 0 { ((4 - resto) << 1) as u32 } else { 0 };
            poner_campo(r, 0x672c, 0xf, sesgo);
            poner_campo(r, 0x672c, 0xf0, sesgo);
            v >>= 2;
            let extra = i32::from(resto != 0);
            poner_campo(r, 0x6750, 0xff, (v + extra + 0xdc) as u32);
        }
        let paso = camino as u32 * 0x400;
        let mut v = en(tabla, indice);
        poner_campo(r, 0x40c8 + paso, 0xff00_0000, (v + 0xf8) as u32);
        v *= -4;
        let mut partes = [0u32; 3];
        for p in &mut partes {
            let parte = v.clamp(-128, 127);
            v -= parte;
            *p = parte as u32;
        }
        let [v1, v2, v3] = partes;
        poner_campo(r, 0x41e8 + paso, 0xff, v1);
        poner_campo(r, 0x41f8 + paso, 0xff, v2);
        poner_campo(r, 0x41f8 + paso, 0xff00, v3);
        poner_campo(r, 0x41f8 + paso, 0x00ff_0000, v1);
        poner_campo(r, 0x4208 + paso, 0x00ff_0000, v2);
        poner_campo(r, 0x4208 + paso, 0xff00_0000, v3);
    }
}

/// Lo que cada banda base ajusta después de sus tablas.
fn despues_de_tablas(r: &mut Regs<Bus>) {
    // La primera da su banda base por arrancada; las dos salen de reinicio.
    r.poner32(0x0084, 1 << 2);
    r.poner32(0x0084, 1);
    r.poner32(0x0084, 1 << 8);
    poner(r, 0x0000, 0x4);
    quitar(r, 0x6284, 1 << 19);
    en_las_dos(r, 0x627c, 0x000f_fc00, 0x200);
    en_las_dos(r, 0x6b6c, 0xf000_0000, 0xa);
    en_las_dos(r, 0x6bfc, 0x7800_0000, 0xa);
    en_las_dos(r, 0x6c00, 0x0fff, 0xaaa);
    en_las_dos(r, 0x6bfc, 1 << 31, 1);
    en_las_dos(r, 0x6c00, 1 << 31, 1);
    for bit in [1 << 15, 1 << 19, 1 << 21, 1 << 23] {
        en_las_dos(r, 0x6c04, bit, 0);
    }
    en_las_dos(r, 0x6c08, 0x2, 1);
    en_las_dos(r, 0x6c10, 1 << 25, 1);
    en_las_dos(r, 0x6c10, 1 << 20, 1);
    en_las_dos(r, 0x6bf8, ALTA, 1);
    en_las_dos(r, 0x6bf4, ALTA, 0xe0);
    en_las_dos(r, 0x6bf8, 0x00ff_ffff, 0x00e0_c000);
    en_las_dos(r, 0x6b6c, 0x3fff, 0x3fe0);
    en_las_dos(r, 0x6b6c, 0x0fff_c000, 0x3fe0);
    en_las_dos(r, 0x6b70, 0x7ff, 0x200);
    for d in [0x0cbc, en_la_segunda(0x0cbc)] {
        poner_campo(r, d, 1 << 19, 0);
        poner_campo(r, d, 1 << 19, 1);
    }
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
    let tabla = archivo
        .radio(cadena)
        .ok_or_else(|| Fallo::nuevo(Causa::FaltaFirmware, format!("el firmware no trae la tabla de radio de la cadena {cadena}")))?;
    let mut para_el_firmware = Vec::new();
    recorrer(tabla, rfe, corte, |dir, dato| {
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

/// Lo que se ajusta una vez de las potencias que aplica el MAC: nada por
/// estación, nada forzado.
fn envoltura_de_potencia(r: &mut Regs<Bus>) {
    // Por estación: sin camino propio ni tope.
    for i in 0..32u32 {
        r.e32(0xe500 + 4 * i, 0);
        r.e32(0xed00 + 4 * i, 0);
    }
    envoltura_por_banda(r);
    for banda in [0, 0x4000] {
        r.e32(banda + 0x1_1a84, 0x0201_fe00);
        r.e32(banda + 0x1_1a78, 0x00ff_ec7e);
    }
}

/// La parte de [`envoltura_de_potencia`] que no depende del chip: lo de cada
/// MAC y el camino de escucha del segundo.
pub(crate) fn envoltura_por_banda(r: &mut Regs<Bus>) {
    for banda in [0, 0x4000] {
        r.poner_campo32(banda + 0x1_1b04, 0x0c00_0000, 0x3);
        for (desde, hasta) in [(0x1_1e00, 0x1_2044), (0x1_2048, 0x1_20e4), (0x1_1a30, 0x1_1a38)] {
            for d in (desde..=hasta).step_by(4) {
                r.e32(banda + d, 0);
            }
        }
        r.poner_campo32(banda + 0x1_1a20, 0x0ff8_0000, 0);
        r.poner_campo32(banda + 0x1_1a24, 0x1ff, 0);
        r.poner_campo32(banda + 0x1_1a2c, 0x1ff, 0);
        r.poner_campo32(banda + 0x1_1a44, 0x0003_fe00, 0);
        r.poner_campo32(banda + 0x1_1ae8, 0x0f00_0000, 0);

        // Sin valores forzados.
        r.quitar32(banda + 0x1_1a28, 0x40);
        r.quitar32(banda + 0x1_1a2c, 1 << 19);
        r.quitar32(banda + 0x1_1a44, 1 << 28 | 1 << 18);
        r.poner_campo32(banda + 0x1_1a48, 0x000f_fe00, 0);
        r.poner_campo32(banda + 0x1_1a54, 0x3800_0000, 0);
        r.quitar32(banda + 0x1_1a40, 1 << 29);

        r.e32(banda + 0x1_1b00, 0x00e4_e431);
        r.poner_campo32(banda + 0x1_1b04, 0x7, 0);
    }
    r.poner_campo32(0x1_5988, 0xf000_0000, 0x2);
}

/// Las cadenas de envío y recepción: las dos en las dos bandas base.
fn caminos(r: &mut Regs<Bus>) {
    const COMUNES: [u32; 7] =
        [0x21c8_6900, 0x00e4_e433, 0x3939_0cc9, 0x4e43_3240, 0x90cc_900e, 0x0024_0393, 0x201c_8600];
    for (banda_mac, segunda) in [(0, false), (0x4000, true)] {
        let bb = |d: u32| if segunda { en_la_segunda(d) } else { d };
        poner_campo(r, bb(0x09a4), 0x000e_0000, 0);
        for (i, v) in (0u32..).zip(COMUNES) {
            r.e32(0x1_1a00 + banda_mac + 4 * i, v);
        }
        // Recepción por las dos cadenas y hasta dos flujos.
        poner_campo(r, bb(0x6b54), 0xf, 0);
        poner_campo(r, bb(0x6b54), 0xf, 3);
        poner_campo(r, bb(0x6b50), 0x0003_c000, 3);
        poner_campo(r, bb(0x0418), 0x300, 1);
        poner_campo(r, bb(0x0418), 0x0060_0000, 1);
        poner_campo(r, bb(0x0480), 0x3fc0, 4);
        poner_campo(r, bb(0x0480), 0x0001_c000, 1);
        poner_campo(r, bb(0x0480), 0x0380_0000, 1);
        poner_campo(r, bb(0x0474), 0x1c, 1);
        poner_campo(r, bb(0x0478), 0x0001_c000, 1);
        poner_campo(r, bb(0x0478), 0xff00_0000, 4);
        reiniciar_potencia(r);
    }
}

fn reiniciar_potencia(r: &mut Regs<Bus>) {
    for d in [0xe60c, 0xe70c] {
        poner_campo(r, d, 1 << 16, 0);
        poner_campo(r, d, 1 << 16, 1);
    }
}

/// Los sintetizadores de la radio: con las dos cadenas en una banda base basta
/// el de la primera; con una en cada banda base van los dos.
fn sintetizadores(r: &mut Regs<Bus>, corte: u8, los_dos: bool) -> Result<(), Fallo> {
    if los_dos {
        for cadena in 0..2 {
            if corte == 0 {
                for v in [0x3, 0x2, 0x3] {
                    rf_escribir(r, cadena, 0xa0, 0xc, v)?;
                }
            } else {
                rf_escribir(r, cadena, 0xa0, 0xf, 0xf)?;
            }
        }
        Ok(())
    } else if corte == 0 {
        for v in [0x3, 0x2, 0x3] {
            rf_escribir(r, 0, 0xa0, 0xc, v)?;
        }
        rf_escribir(r, 1, 0xa0, 0xc, 0)
    } else {
        rf_escribir(r, 0, 0xa0, 0xf, 0xf)?;
        rf_escribir(r, 1, 0xa0, 0xf, 0)
    }
}

/// Elige en las dos cadenas el primer juego de resultados de calibración, que
/// es el que el firmware escribe con el canal puesto.
fn juego_de_calibracion(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    for (cadena, coeficientes, lut) in [(0, 0x8104, 0x8154), (1, 0x8204, 0x8254)] {
        poner(r, coeficientes, 1 << 31);
        poner_campo(r, coeficientes, 0x3, 0);
        poner_campo(r, coeficientes, 0x300, 0);
        rf_escribir(r, cadena, 0x01, 0x000e_0000, 0x4)?;
        let v = campo(r, coeficientes, 0x1);
        poner_campo(r, lut, 0x8, v);
        let v = campo(r, coeficientes, 0x2);
        poner_campo(r, lut, 0x20, v);
    }
    Ok(())
}

/// El convertidor de una cadena: el de 160 MHz va con otros valores.
fn convertidor(r: &mut Regs<Bus>, paso: u32, ancho: u8) {
    let (a, b) = if ancho >= 3 { (0xd, 0x6) } else { (0xe, 0x7) };
    poner_campo(r, 0x2a5c + paso, 0xf800_0000, a);
    poner_campo(r, 0x2a60 + paso, 0x7, b);
}

/// La salida de las dos cadenas hacia la primera banda base.
fn un_enlace(r: &mut Regs<Bus>, ancho: u8) {
    poner_campo(r, 0x6b48, 0x1, 0);
    poner_campo(r, 0x703c, 0x1000, 1);
    for paso in [0, 0x100] {
        convertidor(r, paso, ancho);
    }
    repartir(r);
}

fn repartir(r: &mut Regs<Bus>) {
    for v in [0x6180, 0xbbab, 0xaba9, 0xeba9, 0xeaa9] {
        poner_campo(r, 0x0044, 0x0fff_f000, v);
    }
}

/// El arranque del bloque que ejecuta las calibraciones y su programa.
fn preparar_calibracion(r: &mut Regs<Bus>, tabla: &[u8], rfe: u8, corte: u8) -> Result<(), Fallo> {
    for d in [0xe464, 0xe564] {
        poner_campo(r, d, 0x1800_0000, 0x3);
    }
    poner_campo(r, 0x2ab8, 1 << 28, 1);
    poner_campo(r, 0x1008, 0x01ff_ffff, 0x000f_ffff);
    poner_campo(r, 0x0c60, 0x3, 0x3);
    poner_campo(r, 0x0c6c, 0x1, 1);
    poner_campo(r, 0xe4ac, 1 << 27, 1);
    poner_campo(r, 0xe5ac, 1 << 27, 1);
    poner_campo(r, 0x0c7c, 0x00e0_0000, 1);
    poner_campo(r, 0x1c6c, 0x1, 1);
    poner_campo(r, 0x1c7c, 0x00e0_0000, 1);
    poner_campo(r, 0x0c70, 0x200, 1);
    poner_campo(r, 0x0c70, 0x60, 0x3);
    escribir(r, 0x8000, 0x8);
    let listo = espera::hasta(100_000, || {
        escribir(r, 0x8080, 0x4);
        espera::pausa_us(10);
        leer(r, 0x8080) == 0x4
    });
    r.comprobar("arrancar el bloque de calibración")?;
    if !listo {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "el bloque de calibración no contestó"));
    }
    cargar_registros(r, tabla, rfe, corte, |d| BASE + d).con("cargar el programa de calibración")
}

/// Los relojes de la radio que dependen del cristal.
fn relojes(r: &mut Regs<Bus>) -> Result<(), Fallo> {
    let v = xtal_leer(r, 0xe1)?;
    xtal(r, 0xe1, v | 0xf8, 0xff)?;
    let v = xtal_leer(r, 0xd1)?;
    xtal(r, 0xd1, v & !0x60, 0xff)?;
    let v = xtal_leer(r, 0x16)?;
    xtal(r, 0x16, v | 0x38, 0xff)
}

/// La polarización de los amplificadores que la fábrica midió.
fn recortes(r: &mut Regs<Bus>, capacidades: &[u8]) -> Result<(), Fallo> {
    let byte = |d: usize| capacidades.get(d).copied().unwrap_or(0xff);
    if byte(0) == 0xff {
        return Ok(());
    }
    for (cadena, pa, relleno) in [(0, 0x07, 0x08), (1, 0x34, 0x35)] {
        let (v, p) = (u32::from(byte(pa)), u32::from(byte(relleno)));
        rf_escribir(r, cadena, 0x60, 0x0f, v & 0xf)?;
        rf_escribir(r, cadena, 0x60, 0xf00, v >> 4)?;
        rf_escribir(r, cadena, 0x60, 0xf0, p & 0xf)?;
        rf_escribir(r, cadena, 0x60, 0xf000, p >> 4)?;
    }
    Ok(())
}

/// Alimenta la banda base y la radio de cero, carga todas sus tablas y las deja
/// listas para sintonizar.
pub fn encender(
    r: &mut Regs<Bus>,
    par: &Parametros,
    archivo: &Archivo,
    ordenes: &mut Ordenes,
    fabrica: &Fabrica,
    corte: u8,
) -> Result<Ganancias, Fallo> {
    let rfe = fabrica.rfe;
    let banda_base = elemento(archivo, ELEMENTO_BB, "de la banda base")?;
    let ganancia = elemento(archivo, ELEMENTO_BB_GANANCIA, "de ganancias de recepción")?;
    let calibracion = elemento(archivo, ELEMENTO_NCTL, "del bloque de calibración")?;

    r.quitar8(0x0084, 0x03);
    super::mac::activar_banda_base(r)?;
    cargar_registros(r, banda_base, rfe, corte, |d| BASE + d).con("cargar la banda base")?;
    cargar_registros(r, banda_base, rfe, corte, |d| BASE + en_la_segunda(d)).con("cargar la segunda banda base")?;
    let tabla = ganancias(r, ganancia, rfe, corte, BASE)?;
    despues_de_tablas(r);
    for cadena in 0..2 {
        cargar_radio(r, par, archivo, ordenes, cadena, rfe, corte)?;
    }

    // Sin sondeo sin trama vacía ni subida de potencia, y todo para un enlace.
    quitar(r, 0x047c, 0x2);
    quitar(r, 0x147c, 0x2);
    r.quitar32(0x1_1a40, 1 << 16);
    r.quitar32(0x1_5a40, 1 << 16);
    un_enlace(r, 0);
    envoltura_de_potencia(r);
    sintetizadores(r, corte, false).con("encender los sintetizadores")?;
    juego_de_calibracion(r)?;
    relojes(r).con("ajustar los relojes de la radio")?;
    preparar_calibracion(r, calibracion, rfe, corte)?;
    recortes(r, &fabrica.capacidades).con("ajustar los amplificadores")?;
    caminos(r);
    r.comprobar("encender la banda base y la radio")?;
    Ok(tabla)
}

/// El número de un canal como lo guarda la banda base: tramo y posición.
pub(crate) fn indice_de_canal(s: &Sintonia, canal: u8) -> u32 {
    if !s.cinco {
        return u32::from(canal & 0xf);
    }
    let bases: &[u8] = if s.seis { &[1, 33, 65, 97, 129, 161, 193, 225] } else { &[36, 100, 132, 149] };
    let primero = if s.seis { 7 } else { 2 };
    match bases.iter().enumerate().rev().find(|(_, b)| canal >= **b) {
        Some((i, b)) => (primero + i as u32) << 4 | u32::from((canal - b) >> 1) & 0xf,
        None => 0,
    }
}

/// Qué trozo de 20 MHz, de 40 y de 80 del canal es el primario.
pub(crate) fn subcanal(s: &Sintonia) -> (u32, u32, u32) {
    let (p, c) = (i32::from(s.primario), i32::from(s.central));
    let arriba = u32::from(p > c);
    match s.ancho {
        0 => (0, 0, 0),
        1 => (arriba, 0, 0),
        2 => (((p - c + 6) / 4).clamp(0, 3) as u32, arriba, 0),
        _ => (((p - c + 14) / 4).clamp(0, 7) as u32, ((p - c + 12) / 8).clamp(0, 3) as u32, arriba),
    }
}

/// Lo del cambio de canal que el MAC `mac` escribe igual en todos los
/// 802.11be: anchura, subcanales y la comprobación de tasas.
pub(crate) fn canal_del_mac_comun(r: &mut Regs<Bus>, s: &Sintonia, mac: u8) {
    let paso = 0x4000 * u32::from(mac);
    let (de_20, de_40, de_80) = subcanal(s);
    let (modo, reparto) = match s.ancho {
        0 => (0, 0),
        1 => (1, de_20),
        2 => (2, de_20 | de_40 << 4),
        _ => (3, de_20 | de_40 << 4 | de_80 << 8),
    };
    r.poner_campo8(0x1_0010 + paso, 0x7, modo);
    r.e32(0x1_0088 + paso, reparto | (1 << de_20) << 16);
    r.quitar8(0x1_0828 + paso, 0x13);
    r.poner8(0x1_0828 + paso, if s.cinco { 0x03 } else { 0x10 });
}

/// La parte del cambio de canal que toca al MAC `mac`.
fn canal_del_mac(r: &mut Regs<Bus>, s: &Sintonia, mac: u8) {
    let paso = 0x4000 * u32::from(mac);
    canal_del_mac_comun(r, s, mac);
    let (normal, por_turnos) = if s.ancho > 0 { (0x41, 0x41) } else { (0x3f, 0x3e) };
    r.poner_campo32(0x1_033c + paso, 0x7f, normal);
    r.poner_campo32(0x1_0370 + paso, 0x007f_0000, por_turnos);
}

/// Los factores de corrección de portadora de cada canal de 2,4 GHz.
pub(crate) const BARKER: [u32; 14] = [
    0x1fe4f, 0x1ff5e, 0x2006c, 0x2017b, 0x2028a, 0x20399, 0x204a8, 0x205b6, 0x206c5, 0x207d4, 0x208e3, 0x209f2,
    0x20b00, 0x20d8a,
];
pub(crate) const CCK: [u32; 14] = [
    0x2bdac, 0x2bf21, 0x2c095, 0x2c209, 0x2c37e, 0x2c4f2, 0x2c666, 0x2c7db, 0x2c94f, 0x2cac3, 0x2cc38, 0x2cdac,
    0x2cf21, 0x2d29e,
];
/// Los coeficientes del filtro de CCK: los de casi todos los canales y los del
/// 14.
const FILTRO: [u32; 8] = [0x3a63ca, 0x2a833f, 0x1491f8, 0x03c0b0, 0xfccff1, 0xfccfc3, 0xfebfdc, 0xffdff7];
const FILTRO_14: [u32; 8] = [0x3b13ff, 0x1c42de, 0xfdb0ad, 0xf60f6e, 0xfd8f92, 0x02d011, 0x01c02c, 0xfff00a];

fn canal_de_banda_base(r: &mut Regs<Bus>, g: &Ganancias, f: &Fabrica, s: &Sintonia, base: u8) {
    let bb = |d: u32| en_la_banda(base, d);
    let dos = !s.cinco;
    if dos {
        let i = usize::from(s.primario.saturating_sub(1)).min(13);
        poner_campo(r, bb(0x6758), 0x7_ffff, BARKER.get(i).copied().unwrap_or(0));
        poner_campo(r, bb(0x675c), 0x7_ffff, CCK.get(i).copied().unwrap_or(0));
    }

    poner_ganancias(r, g, s, base);
    for d in [0x4160, 0x4560] {
        poner_campo(r, bb(d), 1 << 26, u32::from(dos));
    }
    ganancia_de_fabrica(r, f, s);
    let mhz = u32::from(s.centro_mhz).max(1);
    poner_campo(r, bb(0x6b4c), 0x1fff, mhz);
    poner_campo(r, bb(0x6b50), 0x7f, ((1 << 18) + mhz / 2) / mhz);
    if dos {
        let filtro = if s.central == 14 { &FILTRO_14 } else { &FILTRO };
        for (i, &v) in (0u32..).zip(filtro) {
            poner_campo(r, bb(0x6684 + 4 * i), 0x00ff_ffff, v);
        }
    }
    poner_campo(r, bb(0x0734), 0x00ff_0000, indice_de_canal(s, s.primario));

    // El ancho.
    let (de_20, ..) = subcanal(s);
    poner_campo(r, bb(0x6b54), 0x7000, u32::from(s.ancho));
    poner_campo(r, bb(0x6b50), 0xc000_0000, 0);
    poner_campo(r, bb(0x6b54), 0x0f00, if s.ancho == 0 { 0 } else { de_20 });
    poner_campo(r, bb(0x625c), 0xc000_0000, 1);
    let anchas = u32::from(s.ancho >= 2);
    poner_campo(r, bb(0xe44c), 0x1, anchas);
    poner_campo(r, bb(0xe54c), 0x1, anchas);
    poner_campo(r, bb(0x6b4c), 1 << 31, u32::from(s.ancho == 1));

    // CCK solo existe en 2,4 GHz.
    poner_campo(r, bb(0x0520), 0x1, u32::from(!dos));
    poner_campo(r, bb(0x0700), 0x20, u32::from(dos));
    poner_campo(r, bb(0x0c80), 1 << 31, u32::from(!dos));

    // No hay interferencias propias que anular en este chip.
    poner_campo(r, bb(0x4d34), 0x1, 0);
    for d in [0x41a0, 0x41ac, 0x45a0, 0x45ac] {
        poner_campo(r, bb(d), 0x1000, 0);
    }
    poner_campo(r, bb(0x0704), 0x2, 1);
}

/// El canal en los sintetizadores de `cadenas`.
fn canal_de_radio(r: &mut Regs<Bus>, s: &Sintonia, corte: u8, cadenas: core::ops::Range<u8>) -> Result<(), Fallo> {
    let mut valor = u32::from(s.central);
    if s.seis {
        valor |= 0x3 << 16;
    } else if s.cinco {
        valor |= 0x1 << 16 | 0x1 << 8;
    }
    valor |= u32::from(s.ancho) << 10;
    const CAMPOS: u32 = 0x0003_0000 | 0x1c00 | 0x0300 | 0xff;
    for cadena in cadenas {
        for dir in [0x18, 0x1_0018] {
            let v = rf_leer(r, cadena, dir, TODO_RF)?;
            rf_escribir(r, cadena, dir, TODO_RF, (v & !CAMPOS) | valor)?;
            espera::pausa_us(100);
        }
    }
    if corte == 0 {
        let modo = if s.cinco { 0x0c190 } else { 0x0c990 };
        for (dir, v) in [(0xef, 0x8_0000), (0x33, 0x3), (0x3e, modo), (0x3f, 0xebe38), (0xef, 0)] {
            rf_escribir(r, 0, dir, TODO_RF, v)?;
        }
    }
    Ok(())
}

/// Las compensaciones de potencia digital por tasa, para las dos cadenas en un
/// enlace: 2,4 GHz de cada cadena y 5 y 6 GHz.
const COMPENSACION_2_A: [u32; 22] = [
    0x012c0064, 0x04b00258, 0x00432710, 0x019000a7, 0x06400320, 0x0d05091d, 0x14d50fa0, 0x00000000, 0x01010100,
    0x00000101, 0x01000000, 0x01010101, 0x01010000, 0x02020202, 0x00000404, 0x03020101, 0x04040303, 0x02010000,
    0x03030303, 0x00000505, 0x03030201, 0x05050303,
];
const COMPENSACION_2_B: [u32; 22] = [
    0x012c0064, 0x04b00258, 0x00432710, 0x019000a7, 0x06400320, 0x0d05091d, 0x14d50fa0, 0x00000000, 0x01010100,
    0x00000101, 0x01010000, 0x02020201, 0x02010100, 0x03030202, 0x01000404, 0x04030201, 0x05050404, 0x01010100,
    0x04030303, 0x01000505, 0x03030101, 0x05050404,
];
const COMPENSACION_5: [u32; 22] = [
    0x012c0096, 0x044c02bc, 0x00322710, 0x015e0096, 0x03c8028a, 0x0bb80708, 0x17701194, 0x04030201, 0x05050505,
    0x01000505, 0x07060504, 0x09090908, 0x09070400, 0x0e0d0c0b, 0x03000e0e, 0x0d0b0907, 0x1010100f, 0x0b080500,
    0x1512100d, 0x05001515, 0x100d0b08, 0x15151512,
];

/// Las mismas para una sola cadena por banda base.
const COMPENSACION_2_A_UNO: [u32; 22] = [
    0x012c0064, 0x04b00258, 0x00432710, 0x019000a7, 0x06400320, 0x0d05091d, 0x14d50fa0, 0x00000000, 0x01010000,
    0x00000101, 0x01010101, 0x02020201, 0x02010000, 0x03030202, 0x00000303, 0x03020101, 0x06060504, 0x01010000,
    0x06050403, 0x01000606, 0x05040202, 0x07070706,
];
const COMPENSACION_2_B_UNO: [u32; 22] = [
    0x012c0064, 0x04b00258, 0x00432710, 0x019000a7, 0x06400320, 0x0d05091d, 0x14d50fa0, 0x01010000, 0x01010101,
    0x00000101, 0x01010100, 0x01010101, 0x01010000, 0x02020202, 0x01000202, 0x02020101, 0x03030202, 0x02010000,
    0x05040403, 0x01000606, 0x05040302, 0x07070605,
];
const COMPENSACION_5_UNO: [u32; 22] = [
    0x012c0096, 0x044c02bc, 0x00322710, 0x015e0096, 0x03c8028a, 0x0bb80708, 0x17701194, 0x02020100, 0x03030303,
    0x01000303, 0x05030302, 0x06060605, 0x06050300, 0x0a090807, 0x02000b0b, 0x09080604, 0x0d0d0c0b, 0x08060400,
    0x110f0c0b, 0x05001111, 0x0d0c0907, 0x12121210,
];

/// Con dos bandas base cada una compensa su cadena como de un solo flujo.
fn compensacion_digital(r: &mut Regs<Bus>, s: &Sintonia, sola: Option<u8>) {
    let (a, b) = match (s.cinco, sola) {
        (true, None) => (&COMPENSACION_5, &COMPENSACION_5),
        (false, None) => (&COMPENSACION_2_A, &COMPENSACION_2_B),
        (true, Some(_)) => (&COMPENSACION_5_UNO, &COMPENSACION_5_UNO),
        (false, Some(_)) => (&COMPENSACION_2_A_UNO, &COMPENSACION_2_B_UNO),
    };
    for (cadena, base, tabla) in [(0, 0xba28, a), (1, 0xbb28, b)] {
        if sola.is_some_and(|x| x != cadena) {
            continue;
        }
        for (i, &v) in (0u32..).zip(tabla) {
            escribir(r, base + 4 * i, v);
        }
    }
}

/// Detiene (o repone) el envío y la recepción mientras se cambia el canal.
/// Devuelve las colas que estaban abiertas. `banda`: solo esa, con dos en uso
/// (su MAC, su banda base y su cadena); sin ella, la única con las dos cadenas.
pub fn parar(r: &mut Regs<Bus>, banda: Option<u8>) -> u32 {
    const COLAS: u32 = 0x3_ffff;
    let base = banda.unwrap_or(0);
    let mac = 0x4000 * u32::from(base);
    let bb = |d: u32| en_la_banda(base, d);
    let abiertas = r.l32(0x1_0398 + mac);
    r.e32(0x1_0398 + mac, abiertas & !COLAS);
    r.quitar32(0x1_1440 + mac, 0x1);
    // Detección de radares, seguimiento de potencia y convertidores.
    for d in [0x2800, 0x2900] {
        poner_campo(r, bb(d), 0x2, 0);
    }
    for (cadena, d) in [(0, 0xe610), (1, 0xe710)] {
        if banda.is_none_or(|b| b == cadena) {
            poner_campo(r, d, 0x8, 1);
        }
    }
    let v = campo(r, 0x10fc, 0xff00_0000);
    poner_campo(r, 0x10fc, 0xff00_0000, v | banda.map_or(0x3, |b| 1 << b));
    espera::pausa_us(40);
    poner_campo(r, bb(0x0520), 0x1, 1);
    poner_campo(r, bb(0x0c3c), 0x200, 1);
    espera::pausa_us(1);
    poner_campo(r, bb(0x0704), 0x2, 0);
    abiertas
}

pub fn reanudar(r: &mut Regs<Bus>, s: &Sintonia, abiertas: u32, banda: Option<u8>) {
    let base = banda.unwrap_or(0);
    let mac = 0x4000 * u32::from(base);
    let bb = |d: u32| en_la_banda(base, d);
    // Los informes de recepción vuelven, con su resumen y su CRC.
    r.poner_campo32(0x9c30, 0xff, 3);
    r.e32(0x1_1440 + mac, 0x1 | 0x4 | 0x8 | 0x20 | 0x40);
    let v = campo(r, 0x10fc, 0xff00_0000);
    poner_campo(r, 0x10fc, 0xff00_0000, v & !banda.map_or(0x3, |b| 1 << b));
    for d in [0x2800, 0x2900] {
        poner_campo(r, bb(d), 0x2, 1);
    }
    for (cadena, d) in [(0, 0xe610), (1, 0xe710)] {
        if banda.is_none_or(|b| b == cadena) {
            poner_campo(r, d, 0x8, 0);
        }
    }
    poner_campo(r, bb(0x0704), 0x2, 1);
    if !s.cinco {
        poner_campo(r, bb(0x0520), 0x1, 0);
    }
    poner_campo(r, bb(0x0c3c), 0x200, 0);
    r.e32(0x1_0398 + mac, abiertas);
}

/// Con dos bandas base, cada convertidor a su ancho y las cadenas repartidas,
/// una para cada una.
fn dos_enlaces(r: &mut Regs<Bus>, anchos: [u8; 2]) {
    poner_campo(r, 0x6b48, 0x1, 1);
    poner_campo(r, 0x703c, 0x1000, 0);
    for (paso, ancho) in [0, 0x100].into_iter().zip(anchos) {
        convertidor(r, paso, ancho);
    }
    for v in [0x6180, 0x7bab, 0x3bab, 0x3aab] {
        poner_campo(r, 0x0044, 0x0fff_f000, v);
    }
}

/// Pone el canal: MAC, banda base y radio, con el envío detenido. Sin
/// `reparto`, en la primera banda base con las dos cadenas; con él, en una de
/// las dos con la suya.
pub fn sintonizar(
    r: &mut Regs<Bus>,
    g: &Ganancias,
    f: &Fabrica,
    s: &Sintonia,
    corte: u8,
    reparto: Option<Reparto>,
) -> Result<(), Fallo> {
    let banda = reparto.map(|x| x.banda);
    let base = banda.unwrap_or(0);
    poner_campo(r, 0x6b48, 0x1, 0);
    if base == 0 {
        repartir(r);
    } else {
        for v in [0xbbab, 0xafff, 0xefff, 0xeeff] {
            poner_campo(r, 0x0044, 0x0fff_f000, v);
        }
    }
    sintetizadores(r, corte, reparto.is_some())?;
    espera::pausa_ms(1);
    let abiertas = parar(r, banda);
    canal_del_mac(r, s, base);
    canal_de_banda_base(r, g, f, s, base);
    match banda {
        None => reiniciar_potencia(r),
        Some(b) => {
            let d = if b == 0 { 0xe60c } else { 0xe70c };
            poner_campo(r, d, 1 << 16, 0);
            poner_campo(r, d, 1 << 16, 1);
        }
    }
    let radio = canal_de_radio(r, s, corte, banda.map_or(0..2, |b| b..b + 1));
    reanudar(r, s, abiertas, banda);
    radio?;
    compensacion_digital(r, s, banda);
    match reparto {
        Some(x) => dos_enlaces(r, x.anchos),
        None => un_enlace(r, s.ancho),
    }
    sintetizadores(r, corte, reparto.is_some())?;
    juego_de_calibracion(r)?;
    r.comprobar("sintonizar el canal")
}
