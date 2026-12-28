//! Los descriptores del RT2800: el TXWI de envío, el RXWI de recepción (con
//! las marcas del RXD) y la cola de estados de envío.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, TASAS_LEGADAS, Tasa, Trama, recibida};
use mediatek_wifi::bytes;
use mediatek_wifi::registros::Bus;
use mediatek_wifi::trama::Cabecera;

use crate::regs as r;

// Marcas del RXD.
const RXD_CRC: u32 = 1 << 8;
const RXD_L2PAD: u32 = 1 << 14;
const RXD_AMPDU: u32 = 1 << 15;

/// Cuándo puede salir la trama respecto de la oportunidad de envío.
pub const TXOP_HT: u8 = 0;
pub const TXOP_SIFS: u8 = 2;
pub const TXOP_ESPERAR: u8 = 3;

/// El valor de tasa: MCS (bits 6:0), 40 MHz (7), guarda corta (8) y modo
/// (15:14). `flujos`: las cadenas de envío.
pub fn tasa_de_envio(t: &Tasa, flujos: u8) -> u16 {
    let armar = |modo: u16, indice: u16| modo << 14 | indice;
    match *t {
        Tasa::Legado { x100k, preambulo_corto } => {
            let p = TASAS_LEGADAS.iter().position(|v| *v == x100k).unwrap_or(0) as u16;
            if p < 4 { armar(0, p + if preambulo_corto { 8 } else { 0 }) } else { armar(1, p - 4) }
        }
        Tasa::Ht { mcs, ancho, gi_corto } => {
            let tope = flujos.clamp(1, 3) * 8 - 1;
            armar(2, u16::from(mcs.min(tope))) | u16::from(ancho == Ancho::M40) << 7 | u16::from(gi_corto) << 8
        }
        _ => armar(1, 0),
    }
}

/// La tasa que dice un valor del chip.
pub fn tasa_de(v: u16) -> Tasa {
    let indice = (v & 0x7f) as u8;
    match v >> 14 {
        0 => Tasa::Legado { x100k: TASAS_LEGADAS[usize::from(indice & 3)], preambulo_corto: indice >= 8 },
        1 => Tasa::Legado { x100k: TASAS_LEGADAS[4 + usize::from(indice & 7)], preambulo_corto: false },
        _ => Tasa::Ht { mcs: indice, ancho: if v & 1 << 7 != 0 { Ancho::M40 } else { Ancho::M20 }, gi_corto: v & 1 << 8 != 0 },
    }
}

/// Lo que dice el TXWI de un envío.
pub struct Envio {
    pub fila: u8,
    pub tasa: u16,
    pub acuse: bool,
    /// Ventana de agregación y separación mínima; `None`: no se agrega.
    pub agregacion: Option<(u8, u8)>,
    /// Con qué número vuelve su estado (1 a 15; 0: ninguno).
    pub numero: u8,
    pub txop: u8,
    /// El chip escribe la marca de tiempo (balizas y respuestas a sondas).
    pub marca_de_tiempo: bool,
    /// El chip numera la trama (balizas).
    pub numerar: bool,
}

/// El TXWI (de `largo` bytes) seguido de la trama, con el relleno tras la
/// cabecera.
pub fn armar(e: &Envio, t: &[u8], largo: usize) -> Option<Vec<u8>> {
    let cabecera = Cabecera::de(t)?.largo();
    if cabecera > t.len() || t.len() > 0xfff {
        return None;
    }
    let mut w0 = u32::from(e.tasa) << 16 | u32::from(e.txop & 3) << 8 | u32::from(e.marca_de_tiempo) << 3;
    let mut w1 = u32::from(e.acuse) | u32::from(e.numerar) << 1;
    if let Some((ventana, densidad)) = e.agregacion {
        w0 |= 1 << 4 | u32::from(densidad & 7) << 5;
        w1 |= u32::from(ventana.min(63)) << 2;
    }
    w1 |= u32::from(e.fila) << 8 | (t.len() as u32) << 16 | u32::from(e.numero & 0xf) << 28;
    let mut p = Vec::with_capacity(largo + t.len() + 2);
    p.extend_from_slice(&w0.to_le_bytes());
    p.extend_from_slice(&w1.to_le_bytes());
    p.resize(largo, 0);
    p.extend_from_slice(&t[..cabecera]);
    if cabecera % 4 != 0 {
        p.extend_from_slice(&[0; 2]);
    }
    p.extend_from_slice(&t[cabecera..]);
    Some(p)
}

/// Una trama recibida y la fila de quien la mandó.
pub struct Recibida {
    pub trama: Trama,
    pub fila: u8,
}

/// Lee RXWI (de `largo` bytes) y trama. `correccion` y `lna`: lo que ajusta la
/// señal medida en el canal actual.
pub fn leer(d: &[u8], marcas_rxd: u32, largo: usize, correccion: [i8; 3], lna: u8) -> Option<Recibida> {
    let w0 = bytes::le32(d, 0)?;
    let w1 = bytes::le32(d, 4)?;
    let w2 = bytes::le32(d, 8)?.to_le_bytes();
    let cuerpo = d.get(largo..)?;
    let total = usize::from((w0 >> 16 & 0xfff) as u16);
    let cabecera = Cabecera::de(cuerpo)?.largo();
    let relleno = if marcas_rxd & RXD_L2PAD != 0 { 2 } else { 0 };
    if total < cabecera {
        return None;
    }
    let resto = cuerpo.get(cabecera + relleno..cabecera + relleno + (total - cabecera))?;
    let mut datos = Vec::with_capacity(total);
    datos.extend_from_slice(cuerpo.get(..cabecera)?);
    datos.extend_from_slice(resto);
    let mut marcas = 0;
    if marcas_rxd & RXD_CRC != 0 {
        marcas |= recibida::FCS_MAL;
    }
    if marcas_rxd & RXD_AMPDU != 0 {
        marcas |= recibida::EN_AMPDU;
    }
    let antenas: [i8; 3] = core::array::from_fn(|i| {
        let crudo = w2[i] as i8;
        if crudo == 0 {
            return -128;
        }
        (-12 - i16::from(correccion[i]) - i16::from(lna) - i16::from(crudo)).clamp(-128, 0) as i8
    });
    let senal = antenas.into_iter().max().unwrap_or(-128);
    let trama = Trama {
        datos,
        senal,
        senal_antena: [antenas[0], antenas[1], antenas[2], 0],
        tasa: Some(tasa_de((w1 >> 16) as u16)),
        marcas,
        tid: Some((w0 >> 28) as u8),
        ..Trama::default()
    };
    Some(Recibida { trama, fila: w0 as u8 })
}

/// El estado de un envío.
pub struct Estado {
    pub numero: u8,
    pub fila: u8,
    pub acusada: bool,
    pub tasa: u16,
}

pub fn leer_estado(bus: &mut dyn Bus) -> Option<Estado> {
    let v = bus.leer(r::TX_STA_FIFO);
    if v == u32::MAX || v & 1 == 0 {
        return None;
    }
    Some(Estado { numero: (v >> 1 & 0xf) as u8, fila: (v >> 8) as u8, acusada: v & 1 << 5 != 0, tasa: (v >> 16) as u16 })
}
