//! AR9300 en adelante: la EEPROM (o la memoria de una sola escritura del chip,
//! OTP) guarda solo las diferencias contra una de cinco calibraciones base.
//! Los bloques se leen hacia atrás desde una dirección fija.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use super::mapa::{ar9300 as e, base_9300 as b, modal_9300 as m};
use super::{Datos, Eeprom, Tipo, palabra};
use crate::acceso::Regs;
use crate::ath9::version::Version;

const PLANTILLAS: &[u8] = include_bytes!("plantillas9300.bin");

const CABECERA: usize = 4;
const SUMA: usize = 2;

#[derive(Clone, Copy)]
enum Memoria {
    Eeprom,
    Otp,
}

/// El octeto de la dirección `donde`.
fn octeto(r: &mut Regs, v: &Version, memoria: Memoria, donde: usize) -> Result<u8, Fallo> {
    let valor = match memoria {
        Memoria::Eeprom => u32::from(palabra(r, v, (donde / 2) as u32)?),
        Memoria::Otp => {
            r.leer(0x14000 + 4 * (donde / 4) as u32);
            r.esperar("lectura de la OTP", 0x15f18, 0x7, 0x4, 1_000)?;
            r.leer(0x15f1c)
        }
    };
    let ancho = if matches!(memoria, Memoria::Eeprom) { 2 } else { 4 };
    Ok((valor >> (8 * (donde % ancho))) as u8)
}

/// `n` octetos desde `desde` hacia abajo.
fn tramo(r: &mut Regs, v: &Version, memoria: Memoria, desde: usize, n: usize) -> Result<Vec<u8>, Fallo> {
    if n > desde + 1 {
        return Err(Fallo::protocolo(format!("EEPROM: un bloque de {} octetos no cabe bajo {:#x}", n, desde)));
    }
    (0..n).map(|i| octeto(r, v, memoria, desde - i)).collect()
}

/// Dónde empiezan los bloques, si en algún sitio hay una cabecera.
fn buscar(r: &mut Regs, v: &Version) -> Option<(Memoria, usize)> {
    let primera = if v.es_9485() { 0xfff } else { 0x3ff };
    let sitios = [
        (Memoria::Eeprom, primera),
        (Memoria::Eeprom, 0xfff),
        (Memoria::Eeprom, 0x1ff),
        (Memoria::Otp, 0x3ff),
        (Memoria::Otp, 0x1ff),
    ];
    for (memoria, donde) in sitios {
        // Una tarjeta sin EEPROM no contesta: se prueba la siguiente.
        if let Ok(c) = tramo(r, v, memoria, donde, CABECERA)
            && c != [0; CABECERA]
            && c != [0xff; CABECERA]
        {
            return Some((memoria, donde));
        }
    }
    None
}

/// Aplica un bloque de diferencias: tandas de (salto, largo, octetos).
fn aplicar(estructura: &mut [u8], bloque: &[u8]) -> bool {
    let mut donde = 0usize;
    let mut i = 0usize;
    while i + 2 <= bloque.len() {
        let (salto, largo) = (usize::from(bloque[i]), usize::from(bloque[i + 1]));
        donde += salto;
        if largo > 0 {
            let (Some(destino), Some(origen)) =
                (estructura.get_mut(donde..donde + largo), bloque.get(i + 2..i + 2 + largo))
            else {
                return false;
            };
            destino.copy_from_slice(origen);
            donde += largo;
        }
        i += largo + 2;
    }
    true
}

pub(super) fn leer(r: &mut Regs, v: &Version) -> Result<Eeprom, Fallo> {
    let Some((memoria, mut donde)) = buscar(r, v) else {
        return Err(Fallo::nuevo(Causa::Protocolo, "no hay datos de calibración ni en la EEPROM ni en la OTP"));
    };
    let mut estructura: Vec<u8> = PLANTILLAS[..e::TAM].to_vec();
    let largo_maximo = if v.es_9485() { e::TAM } else { 1023 };
    let mut aplicados = 0;
    for _ in 0..100 {
        if donde < CABECERA {
            break;
        }
        let c = tramo(r, v, memoria, donde, CABECERA)?;
        if c == [0; CABECERA] || c == [0xff; CABECERA] {
            break;
        }
        let codigo = c[0] >> 5;
        let referencia = (c[0] & 0x1f) | ((c[1] >> 2) & 0x20);
        let largo = (usize::from(c[1]) << 4 & 0x7f0) | usize::from(c[2] >> 4);
        if largo > largo_maximo || largo > donde {
            donde -= CABECERA;
            continue;
        }
        let total = CABECERA + largo + SUMA;
        if total > donde + 1 {
            break;
        }
        let bloque = tramo(r, v, memoria, donde, total)?;
        let suma = bloque[CABECERA..CABECERA + largo].iter().fold(0u16, |s, &o| s.wrapping_add(o.into()));
        if suma == u16::from_le_bytes([bloque[CABECERA + largo], bloque[CABECERA + largo + 1]]) {
            let datos = &bloque[CABECERA..CABECERA + largo];
            match codigo {
                0 if largo == e::TAM => {
                    estructura.copy_from_slice(datos);
                    aplicados += 1;
                }
                3 => {
                    if referencia != 0 {
                        let base = PLANTILLAS.chunks_exact(e::TAM).find(|p| p[e::TEMPLATE_VERSION] == referencia);
                        let Some(base) = base else {
                            donde = donde.saturating_sub(total);
                            continue;
                        };
                        estructura.copy_from_slice(base);
                    }
                    if aplicar(&mut estructura, datos) {
                        aplicados += 1;
                    }
                }
                _ => {}
            }
        }
        donde = donde.saturating_sub(total);
    }
    if aplicados == 0 {
        return Err(Fallo::nuevo(Causa::Protocolo, "EEPROM/OTP: ningún bloque de calibración es válido"));
    }
    let mut eep = Eeprom { tipo: Tipo::Ar9300, octetos: estructura, grande: false, d: Datos::default() };
    let base = e::BASE_EEP_HEADER;
    let mut mac = [0u8; 6];
    mac.copy_from_slice(eep.trozo(e::MAC_ADDR, 6).unwrap_or(&[0; 6]));
    let cadenas = eep.u8(base + b::TXRX_MASK);
    let ganancias = eep.u8(base + b::TXRXGAIN);
    let antena = |modal: usize| eep.i8(modal + m::ANTENNA_GAIN).max(0) as u8;
    eep.d = Datos {
        modos: eep.u8(base + b::OP_CAP_FLAGS),
        tx: cadenas >> 4,
        rx: cadenas & 0xf,
        mac,
        revision: eep.u8(e::EEPROM_VERSION).into(),
        dominio: eep.u16(base + b::REG_DMN),
        rf_silencio: eep.u8(base + b::RF_SILENT).into(),
        reloj_rapido: true,
        reloj_pwd: false,
        lazo_abierto: false,
        fraccion_5g: false,
        ganancia_tx: ganancias >> 4,
        ganancia_rx: ganancias & 0xf,
        antena: [antena(e::MODAL_HEADER2_G), antena(e::MODAL_HEADER5_G)],
        umbral_ruido: [
            eep.i8(e::MODAL_HEADER2_G + m::NOISE_FLOOR_THRESH_CH),
            eep.i8(e::MODAL_HEADER5_G + m::NOISE_FLOOR_THRESH_CH),
        ],
    };
    Ok(eep)
}
