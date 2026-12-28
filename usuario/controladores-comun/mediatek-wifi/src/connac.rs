//! Los descriptores de la generación connac2 (MT7921/7922, MT7915/7916): el de
//! envío (TXD), el de recepción (RXD) y los avisos de cómo terminó un envío.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Formato, Tasa, Trama, mhz_de, recibida};

use crate::bytes;
use crate::tasas;
use crate::trama::{self, Cabecera};

/// Qué es un paquete del aparato (bits 31:27 de su primera palabra).
pub mod paquete {
    pub const ESTADO_ENVIO: u32 = 0;
    pub const DATOS: u32 = 2;
    pub const LIBERADOS: u32 = 6;
    pub const EVENTO: u32 = 7;
    pub const DATOS_DEL_MCU: u32 = 8;
}

/// La clase de un paquete; un evento con la marca 1 es una trama que pasó por el MCU.
pub fn clase(p: &[u8]) -> Option<u32> {
    let d = bytes::le32(p, 0)?;
    let tipo = d >> 27;
    Some(if tipo == paquete::EVENTO && (d >> 16) & 0xf == 1 { paquete::DATOS_DEL_MCU } else { tipo })
}

/// Colas LMAC fuera de las cuatro de acceso.
pub const COLA_GESTION: u8 = 0x10;
pub const COLA_GRUPO: u8 = 0x11;
pub const COLA_BALIZA: u8 = 0x12;

/// Con qué enviar una trama 802.11.
pub struct Envio {
    pub wcid: u16,
    pub omac: u8,
    pub banda: u8,
    /// Cola LMAC: `conjunto_wmm * 4 + 3 - aci`, o una de las de arriba.
    pub cola: u8,
    pub usb: bool,
    /// El chip la cifra con la clave de `wcid`.
    pub protegida: bool,
    /// Gestión de grupo protegida con BIP.
    pub bip: bool,
    pub sin_acuse: bool,
    /// Tasa fija (modo << 6 | índice, flujos en 12:10); `None`: la elige el chip.
    pub tasa: Option<u16>,
    pub antenas: u8,
    /// Distinto de 0: pedir el estado con este número.
    pub marca: u8,
    /// Usar la secuencia que trae la trama.
    pub numerada: bool,
}

/// Largo del descriptor: 32 bytes por PCIe, 64 por USB y SDIO.
pub fn largo_txd(usb: bool) -> usize {
    if usb { 64 } else { 32 }
}

/// Arma el TXD de una trama 802.11. Las dos últimas cuentan el descriptor en su
/// largo total.
pub fn txd(e: &Envio, t: &[u8]) -> Option<[u32; 16]> {
    let c = Cabecera::de(t)?;
    let mut d = [0u32; 16];
    let largo = t.len().checked_add(largo_txd(e.usb))?;
    if largo > 0xffff || t.len() < c.largo() {
        return None;
    }
    let grupo = trama::es_grupo(&c.direccion1());
    let formato: u32 = if e.usb { 1 } else { 0 };
    let tid = c.tid().or_else(|| c.pide_agregar()).unwrap_or(0);
    d[0] = largo as u32 | formato << 23 | u32::from(e.cola) << 25;
    d[1] = 1 << 31
        | u32::from(e.banda != 0) << 30
        | u32::from(e.omac & 0x3f) << 24
        | u32::from(tid & 7) << 20
        | 2 << 16
        | ((c.largo() / 2) as u32) << 11
        | u32::from(e.wcid & 0x3ff);
    let fija = e.tasa.filter(|_| !c.es_datos() || grupo);
    let mut d2 = u32::from(c.tipo()) << 4 | u32::from(c.subtipo()) | u32::from(grupo) << 10;
    if e.bip {
        d2 |= 1 << 11;
    }
    if c.mas_fragmentos() {
        d2 |= if c.fragmento() == 0 { 1 << 14 } else { 2 << 14 };
    } else if c.fragmento() != 0 {
        d2 |= 3 << 14;
    }
    let mut d3: u32 = 15 << 11;
    if e.protegida && !e.bip {
        d3 |= 1 << 1;
    }
    if e.sin_acuse {
        d3 |= 1;
    }
    if e.numerada {
        d3 |= 1 << 31 | u32::from(c.secuencia() >> 4) << 16;
    }
    let mut d7: u32 = 0;
    if let Some(tasa) = fija {
        // Tasa fija: con campo HTC, sin agregar y con la ruta de antenas.
        d2 |= 1 << 31 | 1 << 13;
        d3 |= 1 << 28;
        d[6] = u32::from(tasa & 0x3fff) << 16 | 1 << 2;
        if e.antenas.count_ones() > 1 {
            d7 |= (24 + u32::from(e.banda)) << 11;
        }
    }
    d[2] = d2;
    d[3] = d3;
    d[5] = if e.marca != 0 { u32::from(e.marca) | 1 << 10 } else { 0 };
    if e.usb {
        d[8] = u32::from(c.tipo()) << 4 | u32::from(c.subtipo());
    } else {
        d7 |= u32::from(c.tipo()) << 20 | u32::from(c.subtipo()) << 16;
    }
    d[7] = d7;
    Some(d)
}

/// Una trama recibida y la fila de la tabla (WCID) de quien la mandó.
pub struct Recibido {
    pub trama: Trama,
    pub wcid: u16,
}

/// La señal en dBm de un RCPI.
pub fn dbm(rcpi: u8) -> i8 {
    ((i16::from(rcpi) - 220) / 2).clamp(-128, 0) as i8
}

/// La frecuencia del número de canal que trae el RXD (desde 181, 6 GHz).
fn frecuencia(n: u8) -> u16 {
    let mhz = match n {
        181.. => mhz_de(Banda::G6, (n - 181).saturating_mul(4).saturating_add(1)),
        15.. => mhz_de(Banda::G5, n),
        _ => mhz_de(Banda::G2, n),
    };
    mhz.unwrap_or(0)
}

/// Interpreta un paquete de datos. `None` si está mal formado o el chip dice que
/// no vale; las de FCS o ICV malos solo se entregan con `todo` (monitor).
pub fn leer_trama(p: &[u8], antenas: u8, todo: bool) -> Option<Recibido> {
    let palabra = |n: usize| bytes::le32(p, n * 4);
    let total = (palabra(0)? & 0xffff) as usize;
    let p = p.get(..total.min(p.len()))?;
    let palabra = |n: usize| bytes::le32(p, n * 4);
    let (d1, d2, d3, d4) = (palabra(1)?, palabra(2)?, palabra(3)?, palabra(4)?);
    // Error de A-MSDU o de largo, o convertida a Ethernet (no se pide).
    if d2 & (1 << 23 | 1 << 24 | 1 << 13) != 0 {
        return None;
    }
    let fcs = d1 & (1 << 27) != 0;
    let icv = d1 & (1 << 25) != 0;
    if (fcs || icv) && !todo {
        return None;
    }
    let mut t = Trama { formato: Formato::Dot11, mhz: frecuencia((d3 >> 8) as u8), ..Trama::default() };
    if fcs {
        t.marcas |= recibida::FCS_MAL;
    }
    let cifrado = (d1 >> 16) & 0x1f;
    // Con 6 (BIP) la trama conserva su MME para que la compruebe el servicio.
    let descifrada = cifrado != 0 && cifrado != 6 && d1 & (1 << 23 | 1 << 24) == 0 && !icv;
    if descifrada {
        t.marcas |= recibida::DESCIFRADA | recibida::SIN_CABECERA | recibida::SIN_FINAL;
        t.indice_clave = Some(((d1 >> 21) & 3) as u8);
    }
    if d1 & (1 << 26) != 0 {
        t.marcas |= recibida::MICHAEL_MAL;
    } else if descifrada && cifrado == 2 {
        t.marcas |= recibida::MICHAEL_BIEN;
    }
    let mut o = 24usize;
    // Grupo 4: campos de la cabecera 802.11 (se usan los de la propia trama).
    if d1 & (1 << 14) != 0 {
        o += 16;
    }
    // Grupo 1: el número de paquete.
    if d1 & (1 << 11) != 0 {
        if descifrada {
            let v = p.get(o..o + 6)?;
            t.pn = Some(v.iter().rev().fold(0u64, |n, b| n << 8 | u64::from(*b)));
        }
        o += 16;
    }
    // Grupo 2: el reloj.
    if d1 & (1 << 12) != 0 {
        let tsf = bytes::le32(p, o)?;
        t.tsf = u64::from(tsf);
        if d2 & (1 << 30) == 0 {
            t.marcas |= recibida::EN_AMPDU;
            t.ampdu = tsf;
        }
        o += 8;
    }
    // Grupo 3: cómo se transmitió y con qué señal.
    if d1 & (1 << 13) != 0 {
        let v0 = bytes::le32(p, o)?;
        let mut rcpi = bytes::le32(p, o + 4)?;
        o += 8;
        let modo = ((v0 >> 24) & 0xf) as u8;
        let indice = (v0 & 0x7f) as u8;
        let mut flujos = ((v0 >> 7) & 7) as u8 + 1;
        if (v0 >> 22) & 3 != 0 && flujos > 1 {
            flujos /= 2;
        }
        let ancho = match (v0 >> 12) & 7 {
            0 => Ancho::M20,
            1 => Ancho::M40,
            2 => Ancho::M80,
            _ => Ancho::M160,
        };
        t.tasa = tasas::de_chip(modo, indice, flujos, ancho, ((v0 >> 15) & 3) as u8, indice & 0x10 != 0 && modo >= tasas::MODO_HE_SU);
        // Grupo 5: 24 bytes más del vector, con su propio RCPI al empezar.
        if d1 & (1 << 15) != 0 {
            o += 24;
            rcpi = bytes::le32(p, o)?;
            o += 48;
        }
        for (i, b) in rcpi.to_le_bytes().iter().enumerate() {
            if antenas & (1 << i) != 0 {
                t.senal_antena[i] = dbm(*b);
                if t.senal == 0 || t.senal_antena[i] > t.senal {
                    t.senal = t.senal_antena[i];
                }
            }
        }
    }
    // Parte de un A-MSDU que el chip separó: 3 la primera, 2 las de en medio.
    let amsdu = d4 & 3;
    if amsdu >= 2 {
        t.marcas |= recibida::PARTE_AMSDU;
    }
    let desde = o.checked_add(2 * ((d2 >> 14) & 3) as usize)?;
    let cuerpo = p.get(desde..)?;
    let largo_cabecera = Cabecera::de(cuerpo)?.largo();
    if amsdu != 0 && cuerpo.len() >= largo_cabecera + 2 {
        // Entre la cabecera y la subtrama quedan dos bytes de relleno.
        let mut v = Vec::with_capacity(cuerpo.len() - 2);
        v.extend_from_slice(&cuerpo[..largo_cabecera]);
        v.extend_from_slice(&cuerpo[largo_cabecera + 2..]);
        t.datos = v;
    } else {
        t.datos = cuerpo.to_vec();
    }
    Some(Recibido { trama: t, wcid: (d1 & 0x3ff) as u16 })
}

/// Cómo terminó una transmisión de la que se pidió el estado.
#[derive(Clone, Copy, Debug)]
pub struct Estado {
    pub wcid: u16,
    pub marca: u8,
    pub acusada: bool,
    pub tasa: Option<Tasa>,
}

/// Los estados de un paquete `ESTADO_ENVIO`: entradas de 8 palabras desde la 2.
pub fn leer_estados(p: &[u8]) -> Vec<Estado> {
    let total = bytes::le32(p, 0).map(|v| (v & 0xffff) as usize).unwrap_or(0).min(p.len());
    let mut v = Vec::new();
    let mut o = 8;
    while o + 32 <= total {
        let (Some(a), Some(c), Some(d)) = (bytes::le32(p, o), bytes::le32(p, o + 8), bytes::le32(p, o + 12)) else { break };
        o += 32;
        // Los de formato PPDU no traen la marca.
        if (a >> 23) & 3 == 2 {
            continue;
        }
        let tasa = tasas::de_chip(((a >> 6) & 0xf) as u8, (a & 0x3f) as u8, ((a >> 10) & 7) as u8 + 1, Ancho::M20, 0, false);
        v.push(Estado { wcid: ((c >> 16) & 0x3ff) as u16, marca: (d >> 24) as u8, acusada: a & (7 << 16) == 0, tasa });
    }
    v
}

/// Una entrada de `LIBERADOS`: el chip terminó con ese búfer de envío (solo PCIe).
#[derive(Clone, Copy, Debug)]
pub struct Liberado {
    pub ficha: u16,
    pub wcid: Option<u16>,
    pub fallida: bool,
    pub reintentos: u16,
}

pub fn leer_liberados(p: &[u8]) -> Vec<Liberado> {
    let Some(cuenta) = bytes::le16(p, 2) else { return Vec::new() };
    let mut cuenta = usize::from(cuenta & 0x3ff);
    let mut v = Vec::new();
    let mut wcid = None;
    let mut o = 8;
    let mut n = 0;
    while n < cuenta {
        let Some(info) = bytes::le32(p, o) else { break };
        o += 4;
        n += 1;
        if info & (1 << 31) != 0 {
            // Cabecera de pareja: la fila de las siguientes.
            wcid = Some(((info >> 14) & 0x3ff) as u16);
            cuenta = (cuenta + 1).min(0x400);
            continue;
        }
        v.push(Liberado {
            ficha: ((info >> 16) & 0x7fff) as u16,
            wcid,
            fallida: (info >> 13) & 3 != 0,
            reintentos: (info & 0x1fff) as u16,
        });
    }
    v
}
