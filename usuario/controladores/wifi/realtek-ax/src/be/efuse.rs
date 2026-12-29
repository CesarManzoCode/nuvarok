//! La memoria de fábrica de los chips 802.11be: se vuelca de cuatro en cuatro
//! bytes y se reparte en bloques lógicos (el de la radio y el del bus). Los
//! bytes de arranque seguro, el corte del silicio y la zona de capacidades se
//! leen aparte, de direcciones altas de la misma memoria.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::{Regs, Via};

use crate::chip::{Chip, Parametros};
use crate::efuse::Fabrica;
use crate::transporte::Bus;

const PARTIR: u32 = 0x0000;
const PEDIR: u32 = 0x0030;
const DATO: u32 = 0x0034;
/// Página de cada bloque lógico y sus bytes.
const BLOQUE_RADIO: (u32, usize) = (1, 0x240);
/// La MAC por PCIe del 8922A no está en la memoria lógica: el chip la deja en
/// registros. El 8922D la trae en el bloque lógico del bus.
const MAC_PCIE: u32 = 0x3104;
/// Por USB la del 8922A está en otros.
const MAC_USB: u32 = 0x4078;
/// Página de ese bloque, sus bytes y dónde va en él la MAC.
const BLOQUE_BUS_8922D: (u32, usize) = (2, 0x4800);
const MAC_8922D: usize = 0x4104;
const ARRANQUE_SEGURO: u32 = 0x1580;
const CORTE: u32 = 0x17c8;

/// Activa o deja en reposo la memoria.
pub fn activar(r: &mut Regs<Bus>, si: bool) {
    if si {
        r.quitar32(0x0068, 1 << 16);
        // Si el estado no llega a cambiar, las lecturas lo dirán.
        espera::hasta(5_000, || r.l32(0x03f0) & 0x03ff_0000 == 0x0220_0000);
    } else {
        r.poner32(0x0068, 1 << 16);
    }
}

fn alimentar(r: &mut Regs<Bus>, corte: u8, si: bool) {
    // El primer corte no lleva los pasos de la parte analógica.
    let analogica = corte != 0;
    if si {
        r.poner8(0x00cc, 1 << 2);
        if analogica {
            r.poner16(PARTIR, 1 << 14);
            espera::pausa_ms(1);
            r.poner16(PARTIR, 1 << 15);
            r.quitar16(PARTIR, 1 << 8);
        }
        r.poner32(0x00a4, 1 << 19);
    } else {
        if analogica {
            r.poner16(PARTIR, 1 << 8);
            r.quitar16(PARTIR, 1 << 15);
            espera::pausa_ms(1);
            r.quitar16(PARTIR, 1 << 14);
        }
        r.quitar8(0x00cc, 1 << 2);
        r.quitar32(0x00a4, 1 << 19);
    }
}

fn palabras(r: &mut Regs<Bus>, desde: u32, largo: usize) -> Result<Vec<u8>, Fallo> {
    let mut v = Vec::with_capacity(largo);
    for k in 0..largo / 4 {
        let direccion = desde.saturating_add(4 * k as u32);
        r.e32(PEDIR, direccion & 0xffff);
        let listo = espera::hasta(1_000_000, || r.l32(PEDIR) & (1 << 29) != 0);
        r.comprobar("leer la memoria de fábrica")?;
        if !listo {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("la memoria de fábrica no respondió en {:#06x}", direccion)));
        }
        v.extend_from_slice(&r.l32(DATO).to_le_bytes());
    }
    Ok(v)
}

fn volcar(r: &mut Regs<Bus>, corte: u8, desde: u32, largo: usize) -> Result<Vec<u8>, Fallo> {
    activar(r, true);
    alimentar(r, corte, true);
    let v = palabras(r, desde, largo);
    alimentar(r, corte, false);
    activar(r, false);
    v
}

/// Un bloque lógico: cada entrada de la memoria física son tres bytes de
/// cabecera (página, número de bloque y palabras presentes) y las palabras de
/// dos bytes. `0xff` en la cabecera es el final.
fn expandir(fisica: &[u8], pagina: u32, largo: usize) -> Result<Vec<u8>, Fallo> {
    let mut logica = alloc::vec![0xffu8; largo];
    // Los cuatro primeros bytes son de control.
    let mut i = 4;
    while let Some(&[a, b, c]) = fisica.get(i..i + 3) {
        if a == 0xff || b == 0xff || c == 0xff {
            break;
        }
        i += 3;
        let cabecera = u32::from(a) << 16 | u32::from(b) << 8 | u32::from(c);
        let de_pagina = (cabecera >> 17) & 0x7;
        let bloque = ((cabecera >> 4) & 0x1fff) as usize;
        for palabra in 0..4 {
            if cabecera & (1 << palabra) != 0 {
                continue;
            }
            let Some(origen) = fisica.get(i..i + 2) else {
                return Err(Fallo::protocolo(format!("la memoria de fábrica está mal formada en {:#06x}", i)));
            };
            let destino = (bloque << 3) + (palabra << 1);
            if de_pagina == pagina
                && let Some(hueco) = logica.get_mut(destino..destino + 2)
            {
                hueco.copy_from_slice(origen);
            }
            i += 2;
        }
    }
    Ok(logica)
}

/// Lo que se lee de la memoria: los ajustes y el corte del silicio, si está
/// escrito.
pub fn leer(r: &mut Regs<Bus>, par: &Parametros, corte: u8) -> Result<(Fabrica, Option<u8>), Fallo> {
    // El 8922D lleva los pasos analógicos en todos sus cortes.
    let de_memoria = if par.chip == Chip::R8922d { corte.max(1) } else { corte };
    let fisica = volcar(r, de_memoria, 0, par.efuse_fisico)?;
    let seguro = volcar(r, de_memoria, ARRANQUE_SEGURO, 4)?;
    let escrito = volcar(r, de_memoria, CORTE, 4)?;
    let capacidades = volcar(r, de_memoria, par.phycap_dir as u32, par.phycap_largo)?;
    let radio = expandir(&fisica, BLOQUE_RADIO.0, BLOQUE_RADIO.1)?;

    let mut mac = [0u8; 6];
    if par.chip == Chip::R8922d {
        let bus = expandir(&fisica, BLOQUE_BUS_8922D.0, BLOQUE_BUS_8922D.1)?;
        if let Some(v) = bus.get(MAC_8922D..MAC_8922D + 6) {
            mac.copy_from_slice(v);
        }
    } else {
        let donde = if r.via() == Via::Usb { MAC_USB } else { MAC_PCIE };
        for (k, par_de_bytes) in mac.chunks_mut(2).enumerate() {
            let v = r.l16(donde + 2 * k as u32).to_le_bytes();
            par_de_bytes.copy_from_slice(&v);
        }
        r.comprobar("leer la dirección MAC")?;
    }
    if mac == [0; 6] || mac[0] & 1 != 0 {
        return Err(Fallo::protocolo("el chip no trae una dirección MAC válida"));
    }

    let byte = |d: usize| radio.get(d).copied().unwrap_or(0xff);
    let mut tssi = [[0u8; 25]; 2];
    for (filas, base) in tssi.iter_mut().zip([0x10, 0x3a]) {
        // Entre el OFDM de 2,4 GHz y el de 5 hay siete bytes sin uso.
        for (i, v) in filas.iter_mut().enumerate() {
            *v = byte(base + i + if i < 11 { 0 } else { 7 });
        }
    }
    let mut tssi_6 = [[0xffu8; 32]; 2];
    for (filas, base) in tssi_6.iter_mut().zip([0x100, 0x12a]) {
        for (i, v) in filas.iter_mut().enumerate() {
            *v = byte(base + i);
        }
    }
    // CCK, OFDM de 2,4 GHz, tres tramos de 5 GHz y ocho de 6.
    let ganancia = |cinco: [usize; 5], seis: usize| {
        let mut v = [0xffu8; 13];
        for (i, v) in v.iter_mut().enumerate() {
            *v = byte(cinco.get(i).copied().unwrap_or_else(|| seis + i - 5));
        }
        v
    };

    // El nibble alto del byte 0x17ca es el corte; 15 es «sin escribir».
    let ecv = escrito.get(2).map(|b| b >> 4).filter(|&c| c != 15);
    let fabrica = Fabrica {
        mac,
        rfe: byte(0xca),
        bt: [byte(0xcd), byte(0xce)],
        pais: [byte(0), byte(1)],
        cristal: byte(0xb9),
        arranque_seguro: seguro.get(2..4) != Some(&[0xff, 0xff][..]),
        ganancia_rx: ganancia([0xd5, 0xd4, 0xd6, 0xd7, 0xd8], 0x1a8),
        ganancia_rx_b: ganancia([0xda, 0xd9, 0xdb, 0xdc, 0xdd], 0x1b0),
        ganancia_rx_segunda: if par.chip == Chip::R8922d {
            [ganancia([0xf7, 0xf6, 0xf8, 0xf9, 0xfa], 0x212), ganancia([0xfc, 0xfb, 0xfd, 0xfe, 0xff], 0x21a)]
        } else {
            [[0xff; 13]; 2]
        },
        tssi,
        tssi_6,
        termica: [byte(0xd0), byte(0xd1)],
        capacidades,
    };
    Ok((fabrica, ecv))
}
