//! El ahorro de energía del 8922D: al dormir, el firmware necesita las
//! ganancias de recepción para oír él solo las balizas; al despertar hay que
//! comprobar que salió y reponer lo que no conserva.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Con, Fallo};
use realtek_wifi::Regs;

use super::phy::Banda;
use crate::chip::Parametros;
use crate::efuse::Fabrica;
use crate::ordenes::{CATEGORIA_EXTERNA, Orden, Ordenes};
use crate::sintonia::Sintonia;
use crate::transporte::Bus;

/// Las tablas de la orden: la banda base tiene tres lugares, y cada uno lleva
/// cuatro juegos (cadena A y B escuchando balizas, y las dos en lo normal).
const LUGARES: usize = 3;
const LARGO_DE_LUGAR: usize = 344;
const BASE: usize = 26;
const SIN_ENLACE: u8 = 0xfe;
/// El firmware desde el que la orden lleva además la norma y el color.
const CON_NORMA: u32 = 35 << 16 | 119 << 8;
/// Aviso de cumplido de la banda base.
const CUMPLIDO: u32 = 0x3_007c;

/// Lo de la red en la que se duerme.
pub struct Red<'a> {
    pub fabrica: &'a Fabrica,
    pub canal: Sintonia,
    pub color: u8,
    pub fcc: bool,
    /// La señal de la estación más débil, en dBm.
    pub senal: Option<i8>,
    pub version: u32,
}

fn poner(p: &mut [u8], desde: usize, v: u8) {
    if let Some(d) = p.get_mut(desde) {
        *d = v;
    }
}

/// Un juego (`tabla` de 0 a 3) de las ganancias de un lugar.
fn juego(p: &mut [u8], tabla: usize, b: &Banda, red: &Red<'_>) {
    let cadena = tabla & 1;
    // Las balizas van en el primario de 20 MHz.
    let mut s = red.canal;
    if tabla < 2 {
        s.central = s.primario;
        s.ancho = 0;
    }
    let (ofdm, cck) = b.correcciones(red.fabrica, cadena, &s);
    poner(p, tabla, ofdm);
    if let Some(cck) = cck {
        poner(p, 24 + tabla, ((i32::from(cck) >> 2) + b.base_cck as i32) as u8);
        for i in 0..2 {
            poner(p, 28 + 2 * tabla + i, ((cck as u8) & 0x3) << 1);
        }
    }
    let tramo = crate::be::phy::tramo(&s);
    let ancho = u32::from(s.ancho >= 2);
    for &(que, dato) in b.ganancias.entradas() {
        let (tipo, camino) = (que & 0xff, ((que >> 8) & 0xf) as usize);
        let (bw, gb, clase) = ((que >> 12) & 0xf, (que >> 16) & 0xff, que >> 24);
        if bw >= 2 || gb != tramo || camino != cadena {
            continue;
        }
        let bytes = dato.to_le_bytes();
        // Dónde caen los valores, cuántos y cuántos bytes ocupa cada uno.
        let (desde, cuantos, medida) = match (clase, tipo) {
            (1, _) => {
                // Las compensaciones de 20, 40, 80 y 160 MHz, seguidas.
                let (de, sub) = ((tipo >> 4) as usize, (tipo & 0xf) as usize);
                let (desde, cuantos) = match de {
                    0 => (0, 1),
                    1 => (1, 2),
                    2 => (3, 4),
                    3 => (7 + 4 * sub.min(1), 4),
                    _ => continue,
                };
                (140 + 15 * tabla + desde, cuantos, 1)
            }
            (0 | 3, _) if bw != ancho => continue,
            (0, 0) => (36 + 7 * tabla, 4, 1),
            (0, 1) => (36 + 7 * tabla + 4, 3, 1),
            (0, 2) => (64 + 4 * tabla, 2, 2),
            (3, 0) => (80 + 7 * tabla, 4, 1),
            (3, 1) => (80 + 7 * tabla + 4, 3, 1),
            (3, 2) => (108 + 8 * tabla, 4, 1),
            (3, 3) => (108 + 8 * tabla + 4, 4, 1),
            _ => continue,
        };
        for (i, &v) in bytes.iter().take(cuantos).enumerate() {
            poner(p, desde + medida * i, v);
            // Las de dos bytes llevan el signo extendido.
            if medida == 2 {
                poner(p, desde + medida * i + 1, if v & 0x80 != 0 { 0xff } else { 0 });
            }
        }
    }
}

/// Se llama con el chip recién puesto a dormir.
pub fn dormir(
    r: &mut Regs<Bus>,
    par: &Parametros,
    ordenes: &mut Ordenes,
    b: &Banda,
    red: &Red<'_>,
) -> Result<(), Fallo> {
    let con_norma = red.version >= CON_NORMA;
    let fin = BASE + LUGARES * LARGO_DE_LUGAR;
    let mut p: Vec<u8> = alloc::vec![0; fin + if con_norma { 6 } else { 0 }];
    let s = &red.canal;
    let banda = if s.seis { 2 } else { u8::from(s.cinco) };
    let rssi = red.senal.map_or(0xff, |d| ((i16::from(d) + 110) * 2).clamp(0, 0xfe) as u8);
    for (i, v) in [if con_norma { 0x21 } else { 0x20 }, red.fabrica.rfe, rssi].into_iter().enumerate() {
        poner(&mut p, i, v);
    }
    // El modo de un solo enlace.
    if let Some(d) = p.get_mut(4..8) {
        d.copy_from_slice(&0x1002u32.to_le_bytes());
    }
    // Enlace, canal central, primario, ancho y banda de cada lugar; solo el
    // primero tiene enlace.
    for (i, v) in [0, s.central, s.primario, s.ancho, banda].into_iter().enumerate() {
        poner(&mut p, 8 + LUGARES * i, v);
    }
    for i in 1..LUGARES {
        poner(&mut p, 8 + i, SIN_ENLACE);
    }
    if let Some(lugar) = p.get_mut(BASE..BASE + LARGO_DE_LUGAR) {
        for tabla in 0..4 {
            juego(lugar, tabla, b, red);
        }
    }
    if con_norma {
        poner(&mut p, fin, u8::from(!red.fcc));
        poner(&mut p, fin + 1, red.color);
    }
    r.quitar32(CUMPLIDO, 1);
    let orden = Orden { categoria: CATEGORIA_EXTERNA, clase: 0x2, funcion: 0xe, acuse_al_terminar: false };
    ordenes.mandar(r, par, orden, &p).con("dar al firmware las ganancias para dormir")?;
    if !espera::hasta(5_000, || r.l32(CUMPLIDO) & 1 != 0) {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "el firmware no confirmó las ganancias para dormir"));
    }
    r.comprobar("preparar el ahorro")
}

/// Espera a que el firmware confirme que salió del ahorro el MACID `macid` y
/// repone la compensación de potencia del canal.
pub fn despertar(
    r: &mut Regs<Bus>,
    par: &Parametros,
    ordenes: &mut Ordenes,
    b: &Banda,
    s: &Sintonia,
    macid: u8,
) -> Result<(), Fallo> {
    let vuelta = ordenes.contestacion(r, par.chip, 0xd).con("confirmar la salida del ahorro")?;
    if (vuelta[0] >> 16) != u32::from(macid) || vuelta[1] & 0xff != 0 {
        return Err(Fallo::protocolo(format!(
            "el firmware no salió del ahorro: contestó {:#010x} {:#010x}",
            vuelta[0], vuelta[1],
        )));
    }
    // Cuatro bits por MACID dicen si sigue dormido.
    let dormido = 0xeu32.checked_shl(4 * u32::from(macid)).unwrap_or(0);
    if !espera::hasta(50_000, || r.l32(0x1_0e0c) & dormido == 0) {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "la radio no salió del ahorro"));
    }
    super::phy::compensacion_digital(r, b, s);
    r.comprobar("salir del ahorro")
}
