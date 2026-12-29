//! La memoria de fábrica: la física se lee byte a byte y se expande a la
//! lógica, donde están la MAC, el tipo de placa, el país y el ajuste del
//! cristal.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::{Regs, Via};

use crate::chip::{Chip, Parametros};
use crate::transporte::Bus;

pub struct Fabrica {
    pub mac: [u8; 6],
    pub rfe: u8,
    pub pais: [u8; 2],
    pub cristal: u8,
    /// Los bytes de arranque seguro están escritos.
    pub arranque_seguro: bool,
    /// El ajuste de ganancia de recepción de la memoria lógica: CCK, OFDM de
    /// 2,4 GHz, los tres tramos de 5 GHz y los ocho de 6 (solo el 8852C; en
    /// los demás van sin escribir).
    pub ganancia_rx: [u8; 13],
    /// El mismo ajuste de la segunda cadena (solo los 802.11be; en los demás
    /// va sin escribir).
    pub ganancia_rx_b: [u8; 13],
    /// En el 8922D, por cadena, el ajuste de la mitad alta de cada tramo; en
    /// los demás va sin escribir.
    pub ganancia_rx_segunda: [[u8; 13]; 2],
    /// Por cadena, el ajuste de fábrica del lazo de potencia: 6 grupos de CCK,
    /// 5 de OFDM de 2,4 GHz y 14 de 5 GHz.
    pub tssi: [[u8; 25]; 2],
    /// Lo mismo de 6 GHz (solo el 8852C): 32 grupos de OFDM.
    pub tssi_6: [[u8; 32]; 2],
    /// La temperatura a la que se calibró cada cadena (`0xff` sin escribir).
    pub termica: [u8; 2],
    /// Cómo lleva el Bluetooth y las antenas (bytes 0xcd y 0xce; solo el
    /// 8922D los usa).
    pub bt: [u8; 2],
    /// La zona de capacidades de la memoria física, desde `phycap_dir`.
    pub capacidades: Vec<u8>,
}

/// Enciende o apaga la alimentación de la memoria (no hace falta en 8852A).
fn alimentar(r: &mut Regs<Bus>, chip: Chip, corte: u8, si: bool) {
    if chip == Chip::R8852a {
        return;
    }
    let ayb_cav = chip == Chip::R8852b && corte == 0;
    if si {
        r.poner8(0x00cc, 1 << 2);
        r.poner16(0x0000, 1 << 14);
        espera::pausa_ms(1);
        r.poner16(0x0000, 1 << 15);
        r.quitar16(0x0000, 1 << 8);
        if ayb_cav {
            r.poner32(0x0038, 1 << 19);
        }
    } else {
        if ayb_cav {
            r.quitar32(0x0038, 1 << 19);
        }
        r.poner16(0x0000, 1 << 8);
        r.quitar16(0x0000, 1 << 15);
        espera::pausa_ms(1);
        r.quitar16(0x0000, 1 << 14);
        r.quitar8(0x00cc, 1 << 2);
    }
}

fn leer_fisica(r: &mut Regs<Bus>, desde: u32, largo: usize) -> Result<Vec<u8>, Fallo> {
    let mut v = Vec::with_capacity(largo);
    for direccion in desde..desde.saturating_add(largo as u32) {
        r.e32(0x0030, direccion << 16);
        let mut leido = 0;
        let listo = espera::hasta(1_000_000, || {
            leido = r.l32(0x0030);
            leido & (1 << 29) != 0
        });
        r.comprobar("leer la memoria de fábrica")?;
        if !listo || leido == u32::MAX {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("la memoria de fábrica no respondió en {:#05x}", direccion)));
        }
        v.push(leido as u8);
    }
    Ok(v)
}

/// Cada bloque: dos bytes de cabecera (número de bloque y palabras presentes)
/// y las palabras de dos bytes. `0xff` en la cabecera es el final.
fn expandir(fisica: &[u8], segura: usize, largo: usize) -> Result<Vec<u8>, Fallo> {
    let fin = fisica.len().saturating_sub(segura);
    let mut logica = alloc::vec![0xffu8; largo];
    let mut i = segura;
    while i < fin {
        let (Some(&a), Some(&b)) = (fisica.get(i), fisica.get(i + 1)) else { break };
        if a == 0xff || b == 0xff {
            break;
        }
        let bloque = usize::from(a & 0x0f) << 4 | usize::from(b >> 4);
        i += 2;
        for palabra in 0..4 {
            if b & (1 << palabra) != 0 {
                continue;
            }
            let destino = (bloque << 3) + (palabra << 1);
            let origen = fisica.get(i..i + 2).filter(|_| i + 2 <= fin);
            let (Some(origen), Some(hueco)) = (origen, logica.get_mut(destino..destino + 2)) else {
                return Err(Fallo::protocolo(format!("la memoria de fábrica está mal formada en {:#05x} (bloque {})", i, bloque)));
            };
            hueco.copy_from_slice(origen);
            i += 2;
        }
    }
    Ok(logica)
}

pub fn leer(r: &mut Regs<Bus>, par: &Parametros, corte: u8) -> Result<Fabrica, Fallo> {
    // El 8852A tiene dos bancos; el de wifi es el 0.
    if par.chip == Chip::R8852a {
        r.poner_campo32(0x0038, 0x3 << 8, 0);
    }
    alimentar(r, par.chip, corte, true);
    let fisica = leer_fisica(r, 0, par.efuse_fisico);
    let arranque = leer_fisica(r, 0x5ec, 2);
    let capacidades = leer_fisica(r, par.phycap_dir as u32, par.phycap_largo);
    alimentar(r, par.chip, corte, false);
    let (fisica, arranque, capacidades) = (fisica?, arranque?, capacidades?);
    let logica = expandir(&fisica, par.efuse_seguro, par.efuse_logico)?;

    // La MAC por USB va detrás de 0x88 bytes de la zona propia del bus; la de
    // SDIO, en su propio sitio.
    let donde_mac = match (r.via(), par.chip) {
        (Via::Usb, Chip::R8852a) => 0x438,
        (Via::Usb, _) => 0x488,
        (Via::Sdio, _) => 0x41a,
        _ => 0x400,
    };
    let byte = |d: usize| logica.get(d).copied().unwrap_or(0xff);
    let mut ganancia_rx = [0xffu8; 13];
    for (i, v) in ganancia_rx.iter_mut().enumerate() {
        *v = match i {
            0..5 => byte([0x2d6, 0x2d4, 0x2d8, 0x2da, 0x2dc][i]),
            _ if par.chip == Chip::R8852c => byte(0x3a8 + 2 * (i - 5)),
            _ => 0xff,
        };
    }
    let mut tssi = [[0u8; 25]; 2];
    for (filas, base) in tssi.iter_mut().zip([0x210, 0x23a]) {
        // Entre el OFDM de 2,4 GHz y el de 5 hay siete bytes sin uso.
        for (i, v) in filas.iter_mut().enumerate() {
            *v = byte(base + i + if i < 11 { 0 } else { 7 });
        }
    }
    let mut tssi_6 = [[0xffu8; 32]; 2];
    if par.chip == Chip::R8852c {
        for (filas, base) in tssi_6.iter_mut().zip([0x300, 0x32a]) {
            for (i, v) in filas.iter_mut().enumerate() {
                *v = byte(base + i);
            }
        }
    }
    let mut mac = [0u8; 6];
    for (i, b) in mac.iter_mut().enumerate() {
        *b = byte(donde_mac + i);
    }
    Ok(Fabrica {
        mac,
        cristal: byte(0x2b9),
        rfe: byte(0x2ca),
        bt: [0xff; 2],
        pais: [byte(0x2cb), byte(0x2cc)],
        arranque_seguro: arranque != [0xff, 0xff],
        ganancia_rx,
        ganancia_rx_b: [0xff; 13],
        ganancia_rx_segunda: [[0xff; 13]; 2],
        tssi,
        tssi_6,
        termica: [byte(0x2d0), byte(0x2d1)],
        capacidades,
    })
}
