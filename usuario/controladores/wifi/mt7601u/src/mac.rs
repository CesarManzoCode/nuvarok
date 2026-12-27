//! Los descriptores del MT7601U: el TXWI de envío, el RXWI de recepción y la
//! cola de estados.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, TASAS_LEGADAS, Tasa, Trama, recibida};
use mediatek_wifi::bytes;
use mediatek_wifi::registros::Bus;
use mediatek_wifi::trama::Cabecera;

use crate::eeprom::Fabrica;
use crate::regs as r;

pub const TXWI: usize = 20;
const RXWI: usize = 28;

/// El valor de tasa del TXWI. El chip solo tiene 2,4 GHz y un flujo.
pub fn tasa_de_envio(t: &Tasa) -> u16 {
    let armar = |phy: u16, indice: u16| phy << 14 | indice;
    match *t {
        Tasa::Legado { x100k, preambulo_corto } => {
            let p = TASAS_LEGADAS.iter().position(|v| *v == x100k).unwrap_or(0) as u16;
            if p < 4 { armar(0, p + if preambulo_corto { 8 } else { 0 }) } else { armar(1, p - 4) }
        }
        Tasa::Ht { mcs, ancho, gi_corto } => {
            // Un flujo: de MCS0 a MCS7.
            armar(2, u16::from(mcs.min(7))) | u16::from(ancho == Ancho::M40) << 7 | u16::from(gi_corto) << 8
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
    /// Con qué número vuelve su estado (1 a 15; 0: sin estado).
    pub numero: u8,
}

/// El TXWI seguido de la trama, con el relleno tras la cabecera.
pub fn armar(e: &Envio, t: &[u8]) -> Option<Vec<u8>> {
    let cabecera = Cabecera::de(t)?.largo();
    if cabecera > t.len() || t.len() > 0xfff {
        return None;
    }
    let mut marcas = 0u16;
    let mut ack = u8::from(e.acuse);
    if let Some((ventana, densidad)) = e.agregacion {
        marcas |= 1 << 4 | u16::from(densidad & 7) << 5;
        ack |= ventana.min(63) << 2;
    }
    let mut p = Vec::with_capacity(TXWI + t.len() + 2);
    p.extend_from_slice(&marcas.to_le_bytes());
    p.extend_from_slice(&e.tasa.to_le_bytes());
    p.push(ack);
    p.push(e.fila);
    p.extend_from_slice(&(t.len() as u16 | u16::from(e.numero & 0xf) << 12).to_le_bytes());
    p.extend_from_slice(&[0; 12]);
    p.extend_from_slice(&t[..cabecera]);
    if cabecera % 4 != 0 {
        p.extend_from_slice(&[0; 2]);
    }
    p.extend_from_slice(&t[cabecera..]);
    Some(p)
}

/// Una trama recibida, la fila de quien la mandó y lo que mide el cristal.
pub struct Recibida {
    pub trama: Trama,
    pub fila: u8,
    pub desvio: i8,
    /// La modulación: 0 CCK, 1 OFDM, 2 y 3 HT.
    pub modo: u8,
}

/// La señal en dBm según la ganancia que el receptor usó.
fn senal(ee: &Fabrica, ganancia: u8, antena: u8, tasa: u16) -> i8 {
    // Atenuación de cada paso del LNA: [auxiliar][40 MHz][paso].
    const LNA: [[[i16; 3]; 2]; 2] = [[[-2, 15, 33], [0, 16, 34]], [[-2, 15, 33], [-2, 16, 34]]];
    let auxiliar = usize::from(antena >> 7);
    let ancho = usize::from(tasa >> 7 & 1);
    let paso = usize::from((ganancia >> 6).saturating_sub(1)).min(2);
    let v = 8 - LNA[auxiliar][ancho][paso] - i16::from(ganancia & 0x3f) - i16::from(ee.ganancia_lna) - i16::from(ee.rssi);
    v.clamp(-127, 0) as i8
}

/// Lee RXWI y trama.
pub fn leer(d: &[u8], ee: &Fabrica) -> Option<Recibida> {
    let info = bytes::le32(d, 0)?;
    let control = bytes::le32(d, 4)?;
    let secuencia_tid = bytes::le16(d, 8)?;
    let tasa = bytes::le16(d, 10)?;
    let antena = bytes::byte(d, 17)?;
    let ganancia = bytes::byte(d, 18)?;
    let desvio = bytes::byte(d, 19)? as i8;
    let cuerpo = d.get(RXWI..)?;
    let mut largo = usize::from((control >> 16 & 0xfff) as u16);
    let cabecera = Cabecera::de(cuerpo)?.largo();
    let relleno = if info & 1 << 14 != 0 { 2 } else { 0 };
    let largo_iv = usize::from((info >> 19 & 7) as u8) * 4;
    let mut marcas = 0u32;
    let descifrada = info & 1 << 16 != 0;
    if descifrada {
        marcas |= recibida::DESCIFRADA | recibida::SIN_CABECERA | recibida::SIN_FINAL;
        if info & 1 << 9 != 0 {
            marcas &= !recibida::DESCIFRADA;
        }
        if info & 1 << 10 != 0 {
            marcas |= recibida::MICHAEL_MAL;
        }
    }
    if info & 1 << 8 != 0 {
        marcas |= recibida::FCS_MAL;
    }
    if info & 1 << 15 != 0 {
        marcas |= recibida::EN_AMPDU;
    }
    // El chip no comprueba el número de paquete: va en el IV que deja.
    let mut pn = None;
    let mut salto = relleno;
    if largo_iv != 0 {
        if largo_iv == 8 {
            let iv = cuerpo.get(cabecera + relleno..cabecera + relleno + 8)?;
            pn = Some(u64::from_be_bytes([0, 0, iv[7], iv[6], iv[5], iv[4], iv[1], iv[0]]));
        }
        // Un fragmento conserva el IV: lo comprueba el servicio.
        if info & 1 << 3 == 0 {
            salto += largo_iv;
            largo = largo.checked_sub(largo_iv)?;
        } else {
            marcas &= !recibida::SIN_CABECERA;
        }
    }
    if largo < cabecera {
        return None;
    }
    let resto = cuerpo.get(cabecera + salto..cabecera + salto + (largo - cabecera))?;
    let mut datos = Vec::with_capacity(largo);
    datos.extend_from_slice(&cuerpo[..cabecera]);
    datos.extend_from_slice(resto);
    let s = senal(ee, ganancia, antena, tasa);
    let trama = Trama {
        datos,
        senal: s,
        senal_antena: [s, 0, 0, 0],
        tasa: Some(tasa_de(tasa)),
        marcas,
        pn,
        indice_clave: descifrada.then_some((control >> 8 & 3) as u8),
        tid: Some((secuencia_tid & 0xf) as u8),
        ..Trama::default()
    };
    Some(Recibida { trama, fila: control as u8, desvio, modo: (tasa >> 14) as u8 })
}

/// El estado de un envío.
pub struct Estado {
    pub numero: u8,
    pub fila: u8,
    pub acusada: bool,
    pub tasa: u16,
}

pub fn leer_estado(bus: &mut dyn Bus) -> Option<Estado> {
    let v = bus.leer(r::TX_STAT_FIFO);
    if v == u32::MAX || v & 1 == 0 {
        return None;
    }
    Some(Estado { numero: (v >> 1 & 0xf) as u8, fila: (v >> 8) as u8, acusada: v & 1 << 5 != 0, tasa: (v >> 16) as u16 })
}
