//! Los descriptores de la generación connac3 (MT7925, MT7996): el de envío
//! (TXD), el de recepción (RXD), los avisos de cómo terminó un envío y los de
//! tramas que el chip ya soltó.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Formato, Trama, mhz_de, recibida};

use crate::bytes;
use crate::connac::{self, Envio, Estado, Liberado, Recibido, paquete};
use crate::tasas;
use crate::trama::{self, Cabecera};

/// La clase de un paquete. Los que el chip marca como «trama» en los bits altos
/// de la primera palabra son datos aunque su tipo diga otra cosa.
pub fn clase(p: &[u8]) -> Option<u32> {
    let d = bytes::le32(p, 0)?;
    if d >> 27 != paquete::DATOS && (d >> 16) & 0x380f == 0x3801 {
        return Some(paquete::DATOS);
    }
    connac::clase(p)
}

/// Arma el TXD de una trama 802.11. `e.tasa` es aquí la posición en la tabla de
/// tasas fijas del chip, y `e.cola` la cola LMAC. La última palabra cuenta el
/// descriptor en el largo total.
pub fn txd(e: &Envio, t: &[u8]) -> Option<[u32; 16]> {
    let c = Cabecera::de(t)?;
    let largo = t.len().checked_add(connac::largo_txd(e.usb))?;
    if largo > 0xffff || t.len() < c.largo() {
        return None;
    }
    let grupo = trama::es_grupo(&c.direccion1());
    let formato: u32 = if e.usb { 1 } else { 0 };
    // Petición de agregación: una trama de gestión con su propio tipo.
    let tid = match c.pide_agregar() {
        Some(_) if c.es_gestion() => 2,
        _ if c.es_gestion() => 0,
        _ => u32::from(c.tid().unwrap_or(0) & 7),
    };
    let fija = e.tasa.filter(|_| !c.es_datos() || grupo);
    let mut d = [0u32; 16];
    d[0] = largo as u32 | formato << 23 | u32::from(e.cola & 0x7f) << 25;
    d[1] = u32::from(e.wcid & 0xfff)
        | u32::from(e.banda & 3) << 12
        | 2 << 14
        | ((c.largo() / 2) as u32 & 0x1f) << 16
        | tid << 21
        | u32::from(e.omac & 0x3f) << 25
        | u32::from(fija.is_some()) << 31;
    if e.bip {
        d[1] |= 1 << 24;
    }
    d[2] = u32::from(c.tipo()) << 4 | u32::from(c.subtipo());
    // Intentos por trama.
    let mut d3: u32 = 15 << 11;
    if e.protegida && !e.bip {
        d3 |= 1 << 1;
    }
    if e.sin_acuse {
        d3 |= 1;
    }
    if grupo {
        d3 |= 1 << 4;
    }
    if e.numerada {
        d3 |= 1 << 31 | u32::from(c.secuencia() >> 4) << 16;
    }
    if fija.is_some() || e.marca != 0 {
        d3 |= 1 << 28;
    }
    d[3] = d3;
    d[5] = if e.marca != 0 { u32::from(e.marca) | 1 << 10 } else { 0 };
    // Una sola trama, sin traducir la dirección.
    d[6] = 1 << 2 | 1 << 3 | 1 << 4;
    if let Some(i) = fija {
        d[6] |= u32::from(i & 0x3f) << 16;
    }
    Some(d)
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
    let total = (bytes::le32(p, 0)? & 0xffff) as usize;
    let p = p.get(..total.min(p.len()))?;
    let palabra = |n: usize| bytes::le32(p, n * 4);
    let (d1, d2, d3, d4) = (palabra(1)?, palabra(2)?, palabra(3)?, palabra(4)?);
    // Error de A-MSDU o de largo, o convertida a Ethernet (no se pide).
    if d2 & (1 << 23 | 1 << 24 | 1 << 7) != 0 {
        return None;
    }
    let fcs = d3 & (1 << 24) != 0;
    let icv = d1 & (1 << 25) != 0;
    if (fcs || icv) && !todo {
        return None;
    }
    let mut t = Trama { formato: Formato::Dot11, mhz: frecuencia((d3 >> 8) as u8), ..Trama::default() };
    if fcs {
        t.marcas |= recibida::FCS_MAL;
    }
    let cifrado = (d2 >> 16) & 0x1f;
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
    let mut o = 32usize;
    // Grupo 4: campos de la cabecera 802.11 (se usan los de la propia trama).
    if d1 & (1 << 19) != 0 {
        o += 16;
    }
    // Grupo 1: el número de paquete.
    if d1 & (1 << 16) != 0 {
        if descifrada {
            let v = p.get(o..o + 6)?;
            t.pn = Some(v.iter().rev().fold(0u64, |n, b| n << 8 | u64::from(*b)));
        }
        o += 16;
    }
    // Grupo 2: el reloj.
    if d1 & (1 << 17) != 0 {
        let tsf = bytes::le32(p, o)?;
        t.tsf = u64::from(tsf);
        if d2 & (1 << 30) == 0 {
            t.marcas |= recibida::EN_AMPDU;
            t.ampdu = tsf;
        }
        o += 16;
    }
    // Grupo 3: cómo se transmitió y con qué señal.
    if d1 & (1 << 18) != 0 {
        let v0 = bytes::le32(p, o)?;
        let v2 = bytes::le32(p, o + 8)?;
        let rcpi = bytes::le32(p, o + 12)?;
        o += 16;
        let modo = ((v2 >> 11) & 0xf) as u8;
        let indice = (v0 & 0x7f) as u8;
        let flujos = ((v0 >> 7) & 0xf) as u8 + 1;
        let ancho = match v2 & 7 {
            0 => Ancho::M20,
            1 => Ancho::M40,
            2 => Ancho::M80,
            3 => Ancho::M160,
            _ => Ancho::M320,
        };
        let gi = ((v2 >> 3) & 3) as u8;
        t.tasa = tasas::de_chip(modo, indice, flujos, ancho, gi, v2 & (1 << 5) != 0 && modo >= tasas::MODO_HE_SU);
        // Grupo 5: otras 24 palabras del vector.
        if d1 & (1 << 20) != 0 {
            o += 96;
        }
        for (i, b) in rcpi.to_le_bytes().iter().enumerate() {
            if antenas & (1 << i) != 0 {
                t.senal_antena[i] = connac::dbm(*b);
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
    let desde = o.checked_add(2 * ((d2 >> 13) & 7) as usize)?;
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
    Some(Recibido { trama: t, wcid: (d1 & 0xfff) as u16 })
}

/// Los estados de un paquete `ESTADO_ENVIO`: entradas de `palabras` (8 en el
/// MT7925, 12 en el MT7996) desde la palabra `desde`.
pub fn leer_estados(p: &[u8], desde: usize, palabras: usize) -> Vec<Estado> {
    let total = bytes::le32(p, 0).map(|v| (v & 0xffff) as usize).unwrap_or(0).min(p.len());
    let mut v = Vec::new();
    let paso = palabras.max(4) * 4;
    let mut o = desde * 4;
    while o + paso <= total {
        let (Some(a), Some(c), Some(d)) = (bytes::le32(p, o), bytes::le32(p, o + 8), bytes::le32(p, o + 12)) else { break };
        o += paso;
        // Los de formato PPDU no traen la marca.
        if (a >> 23) & 3 > 1 {
            continue;
        }
        let flujos = ((a >> 10) & 0xf) as u8 + 1;
        let tasa = tasas::de_chip(((a >> 6) & 0xf) as u8, (a & 0x3f) as u8, flujos, Ancho::M20, 0, false);
        v.push(Estado { wcid: ((c >> 16) & 0xfff) as u16, marca: (d >> 24) as u8, acusada: a & (7 << 16) == 0, tasa });
    }
    v
}

/// Las fichas que un paquete `LIBERADOS` (versión 4) devuelve: dos por palabra,
/// entre cabeceras que dicen de qué fila son y cuánto costó.
pub fn leer_liberados(p: &[u8]) -> Vec<Liberado> {
    let mut v: Vec<Liberado> = Vec::new();
    let Some(cuenta) = bytes::le32(p, 0).map(|d| (d >> 16) & 0x3ff) else { return v };
    if bytes::le32(p, 4).is_none_or(|d| (d >> 16) & 0xf < 4) {
        return v;
    }
    let (mut wcid, mut fallida, mut reintentos) = (None, false, 0u16);
    let mut o = 8;
    let mut vistas = 0u32;
    while vistas < cuenta {
        let Some(info) = bytes::le32(p, o) else { break };
        o += 4;
        if info & (1 << 31) != 0 {
            wcid = Some(((info >> 12) & 0xfff) as u16);
            continue;
        }
        if info & (1 << 30) != 0 {
            fallida = (info >> 28) & 3 != 0;
            reintentos = (((info >> 24) & 0xf) as u16).saturating_sub(1);
            continue;
        }
        for i in 0..2 {
            let ficha = ((info >> (15 * i)) & 0x7fff) as u16;
            if ficha != 0x7fff {
                vistas += 1;
                v.push(Liberado { ficha, wcid, fallida, reintentos });
            }
        }
    }
    v
}

/// El cuerpo de `STA_REC_EHT`, sacado de las capacidades EHT y HE de la otra
/// estación. `dos`: el enlace es de 2,4 GHz. `None` si no alcanzan.
pub fn registro_eht(eht: &[u8], he: &[u8], dos: bool) -> Option<Vec<u8>> {
    // MAC (2) y PHY (9).
    let fijo: &[u8; 11] = eht.first_chunk()?;
    let anchos = he.get(6).copied()?;
    let mapas = eht.get(11..)?;
    // Solo de 20 MHz: ni 40 en 2,4 GHz ni 40, 80 o 160 en las otras.
    let solo_20 = anchos & (0x02 | 0x04 | 0x08) == 0;
    let mut en_20 = [0u8; 4];
    let mut en_80 = [0u8; 3];
    let mut en_160 = [0u8; 3];
    let mut en_320 = [0u8; 3];
    let copiar = |a: &mut [u8], desde: usize| {
        if let Some(t) = mapas.get(desde..desde + a.len()) {
            a.copy_from_slice(t);
        }
    };
    if solo_20 {
        copiar(&mut en_20, 0);
    } else {
        copiar(&mut en_80, 0);
        let hay_160 = !dos && anchos & 0x08 != 0;
        if hay_160 {
            copiar(&mut en_160, 3);
        }
        if fijo[2] & 0x02 != 0 {
            copiar(&mut en_320, if hay_160 { 6 } else { 3 });
        }
    }
    let mut r = Vec::with_capacity(36);
    // Todos los TID; las capacidades MAC, 8 bytes de PHY y el noveno.
    r.extend_from_slice(&[0xff, 0, fijo[0], fijo[1]]);
    r.extend_from_slice(&fijo[2..10]);
    r.push(fijo[10]);
    r.extend_from_slice(&[0; 7]);
    r.extend_from_slice(&en_20);
    r.extend_from_slice(&en_80);
    r.extend_from_slice(&en_160);
    r.extend_from_slice(&en_320);
    r.extend_from_slice(&[0; 3]);
    Some(r)
}
