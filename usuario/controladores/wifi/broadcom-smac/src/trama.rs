//! Lo que va delante de cada trama: la cabecera de envío que lee el
//! microcódigo, la de recepción que deja, las tasas en sus dos codificaciones,
//! el PLCP y la duración que reserva el canal.

use alloc::vec;
use alloc::vec::Vec;

use crate::firmware::Formato;

const SIFS_US: u32 = 10;

// MAC TX control.
const ACUSE: u32 = 0x0000_0001;
const TRAMA_LARGA: u32 = 0x0000_0002;
const MANDAR_RTS: u32 = 0x0000_0004;
const PRIMER_FRAGMENTO: u32 = 0x0000_0008;
const MANDAR_CTS: u32 = 0x0000_0800;
const INDICE_CLAVE_SHIFT: u32 = 20;
const ALGORITMO_SHIFT: u32 = 16;
const RTS_PREAMBULO_CORTO_RESPALDO: u32 = 0x8000_0000;
const RTS_PREAMBULO_CORTO: u32 = 0x4000_0000;
const RESPALDO_PREAMBULO_CORTO: u32 = 0x2000_0000;

// Palabra de la capa física.
const FISICA_OFDM: u16 = 0x0001;
const FISICA_CORTO: u16 = 0x0010;
const FISICA_ANTENA_AUTO: u16 = 0x00C0;

// Clases de codificación de las demás tasas.
const EXTRA_RESPALDO_OFDM: u8 = 0x01;
const EXTRA_RTS_OFDM: u8 = 0x04;
const EXTRA_RTS_RESPALDO_OFDM: u8 = 0x10;

pub fn es_ofdm(x100k: u16) -> bool {
    !matches!(x100k, 10 | 20 | 55 | 110)
}

/// El código de una tasa en el PLCP.
pub fn codigo(x100k: u16) -> u8 {
    match x100k {
        10 => 0x0A,
        20 => 0x14,
        55 => 0x37,
        110 => 0x6E,
        60 => 0x0B,
        90 => 0x0F,
        120 => 0x0A,
        180 => 0x0E,
        240 => 0x09,
        360 => 0x0D,
        480 => 0x08,
        540 => 0x0C,
        _ => 0x0A,
    }
}

/// La tasa de un PLCP recibido.
fn tasa_del_plcp(primero: u8, ofdm: bool) -> Option<u16> {
    if ofdm {
        Some(match primero & 0x0F {
            0x0B => 60,
            0x0F => 90,
            0x0A => 120,
            0x0E => 180,
            0x09 => 240,
            0x0D => 360,
            0x08 => 480,
            0x0C => 540,
            _ => return None,
        })
    } else {
        Some(match primero {
            0x0A => 10,
            0x14 => 20,
            0x37 => 55,
            0x6E => 110,
            _ => return None,
        })
    }
}

/// La tasa a la que se baja si la primera no pasa.
pub fn respaldo(x100k: u16) -> u16 {
    match x100k {
        10 | 20 => 10,
        55 => 20,
        110 => 55,
        60 => 55,
        90 => 60,
        120 => 90,
        180 => 120,
        240 => 180,
        360 => 240,
        480 => 360,
        540 => 480,
        _ => 10,
    }
}

/// Los 6 bytes del PLCP de una trama de `bytes` (con su FCS).
pub fn plcp(bytes: usize, x100k: u16) -> [u8; 6] {
    let mut p = [0u8; 6];
    let bytes = bytes as u32;
    if es_ofdm(x100k) {
        let v = u32::from(codigo(x100k)) | (bytes & 0xFFF) << 5;
        p[..4].copy_from_slice(&v.to_le_bytes());
    } else {
        // En CCK el largo va en microsegundos.
        let tasa = u32::from(x100k.max(10));
        let us = (bytes * 80).div_ceil(tasa);
        let servicio = if x100k == 110 && (bytes * 80) % tasa > 0 && (bytes * 8) % 11 < 4 { 0x84 } else { 0x04 };
        p[0] = codigo(x100k);
        p[1] = servicio;
        p[2..4].copy_from_slice(&(us as u16).to_le_bytes());
    }
    p
}

/// Microsegundos en el aire de una trama de `bytes` (con su FCS).
fn en_el_aire(bytes: usize, x100k: u16, corto: bool) -> u32 {
    let bytes = bytes as u32;
    if es_ofdm(x100k) {
        let por_simbolo = u32::from(x100k) * 4 / 10;
        // Preámbulo y señal, símbolos de 4 µs y la extensión de 802.11g.
        20 + 4 * (16 + 6 + 8 * bytes).div_ceil(por_simbolo.max(1)) + 6
    } else {
        let preambulo = if corto && x100k != 10 { 96 } else { 192 };
        preambulo + (bytes * 80).div_ceil(u32::from(x100k.max(10)))
    }
}

/// La tasa con que contesta el otro (ACK o CTS).
fn de_respuesta(x100k: u16) -> u16 {
    match x100k {
        240.. if es_ofdm(x100k) => 240,
        120.. if es_ofdm(x100k) => 120,
        _ if es_ofdm(x100k) => 60,
        10 => 10,
        _ => 20,
    }
}

fn a_u16(us: u32) -> u16 {
    u16::try_from(us.min(32_767)).unwrap_or(32_767)
}

/// El largo de la cabecera 802.11 según su control de trama.
pub fn largo_de_cabecera(t: &[u8]) -> Option<usize> {
    let &[c0, c1, ..] = t else { return None };
    let tipo = (c0 >> 2) & 3;
    let mut largo = 24;
    if tipo == 2 {
        if c1 & 3 == 3 {
            largo += 6;
        }
        if c0 & 0x80 != 0 {
            largo += 2;
            if c1 & 0x80 != 0 {
                largo += 4;
            }
        }
    } else if tipo == 0 && c1 & 0x80 != 0 {
        largo += 4;
    }
    Some(largo)
}

/// Con qué clave del chip sale una trama.
#[derive(Clone, Copy)]
pub struct ClaveDeEnvio {
    pub indice: u8,
    pub algoritmo: u8,
    /// Bytes de IV o número de paquete tras la cabecera 802.11 y bytes que el
    /// chip agrega al final.
    pub iv: usize,
    pub final_: usize,
}

pub struct Plan {
    pub tasa: u16,
    pub respaldo: u16,
    pub preambulo_corto: bool,
    pub rts: bool,
    pub cts: bool,
    pub acuse: bool,
    pub cookie: u16,
    pub canal: u8,
    pub clave: Option<ClaveDeEnvio>,
}

/// Arma la cabecera de envío de `trama` (802.11 sin FCS) y le pone la duración
/// si no la trae.
pub fn cabecera(formato: Formato, p: &Plan, trama: &mut [u8]) -> Option<Vec<u8>> {
    let largo = largo_de_cabecera(trama)?;
    if trama.len() < 10 {
        return None;
    }
    let c0 = trama[0];
    let control = (c0 >> 2) & 3 == 1;
    let extra_final = p.clave.map_or(0, |c| c.final_);
    let bytes = trama.len() + extra_final + 4;
    let mut ra = [0u8; 6];
    ra.copy_from_slice(&trama[4..10]);
    let grupo = ra[0] & 1 != 0;
    let acuse = p.acuse && !grupo;
    let ack = |tasa: u16| en_el_aire(14, de_respuesta(tasa), p.preambulo_corto);
    let dura = |tasa: u16| if acuse { a_u16(SIFS_US + ack(tasa)) } else { 0 };

    // La duración de la trama: la del acuse que la sigue. Las de control (el
    // `PS-Poll` lleva ahí el identificador) se dejan como vienen.
    let traia = u16::from_le_bytes([trama[2], trama[3]]);
    let mut duracion_respaldo = traia;
    if !control && traia == 0 {
        trama[2..4].copy_from_slice(&dura(p.tasa).to_le_bytes());
        duracion_respaldo = dura(p.respaldo);
    }

    let n = formato.cabecera_envio();
    let mut h = vec![0u8; n];
    let mut mac_ctl = 0u32;
    if acuse {
        mac_ctl |= ACUSE;
    }
    if trama.get(22).is_none_or(|f| f & 0x0F == 0) {
        mac_ctl |= PRIMER_FRAGMENTO;
    }
    let mut extra = 0u8;
    if es_ofdm(p.respaldo) {
        extra |= EXTRA_RESPALDO_OFDM;
    }
    if p.preambulo_corto {
        mac_ctl |= RESPALDO_PREAMBULO_CORTO;
    }

    h[4..6].copy_from_slice(&trama[0..2]);
    let mut fisica = if es_ofdm(p.tasa) { FISICA_OFDM } else { 0 };
    if p.preambulo_corto && !es_ofdm(p.tasa) && p.tasa != 10 {
        fisica |= FISICA_CORTO;
    }
    fisica |= FISICA_ANTENA_AUTO;
    h[8..10].copy_from_slice(&fisica.to_le_bytes());
    h[18] = codigo(p.tasa);
    h[21] = p.canal;
    if let Some(c) = p.clave {
        mac_ctl |= u32::from(c.indice) << INDICE_CLAVE_SHIFT & 0x0FF0_0000;
        mac_ctl |= u32::from(c.algoritmo) << ALGORITMO_SHIFT & 0x0007_0000;
        let iv = trama.get(largo..largo + c.iv.min(16))?;
        h[22..22 + iv.len()].copy_from_slice(iv);
    }
    h[38..44].copy_from_slice(&ra);
    h[54..60].copy_from_slice(&plcp(bytes, p.respaldo));
    h[60..62].copy_from_slice(&duracion_respaldo.to_le_bytes());

    // Dónde caen la cookie, el PLCP del RTS, el RTS y el PLCP principal.
    let (cookie_en, rts_plcp, rts_trama, plcp_en) = match formato {
        Formato::V598 => (76, 88, 94, 112),
        Formato::V410 => (76, 80, 86, 104),
        Formato::V351 => (72, 76, 82, 100),
    };
    h[cookie_en..cookie_en + 2].copy_from_slice(&p.cookie.to_le_bytes());
    h[plcp_en..plcp_en + 6].copy_from_slice(&plcp(bytes, p.tasa));

    if (p.rts || p.cts) && !control {
        mac_ctl |= TRAMA_LARGA;
        let basica = if es_ofdm(p.tasa) { 240 } else { 110.min(p.tasa.max(20)) };
        let basica_respaldo = respaldo(basica);
        let de_control = |rate: u16| {
            // El CTS, los datos y su acuse, con sus separaciones.
            let datos = en_el_aire(bytes, p.tasa, p.preambulo_corto);
            let resto = if acuse { SIFS_US + ack(p.tasa) } else { 0 };
            if p.rts {
                a_u16(2 * SIFS_US + en_el_aire(14, de_respuesta(rate), p.preambulo_corto) + datos + resto)
            } else {
                a_u16(SIFS_US + datos + resto)
            }
        };
        let mut rts = [0u8; 16];
        let octetos = if p.rts {
            mac_ctl |= MANDAR_RTS;
            rts[0] = 0xB4;
            rts[4..10].copy_from_slice(&ra);
            if let Some(ta) = trama.get(10..16) {
                rts[10..16].copy_from_slice(ta);
            }
            20
        } else {
            mac_ctl |= MANDAR_CTS;
            rts[0] = 0xC4;
            // El CTS a sí mismo va dirigido a la propia dirección.
            if let Some(ta) = trama.get(10..16) {
                rts[4..10].copy_from_slice(ta);
            }
            14
        };
        rts[2..4].copy_from_slice(&de_control(basica).to_le_bytes());
        h[rts_trama..rts_trama + 16].copy_from_slice(&rts);
        h[rts_plcp..rts_plcp + 6].copy_from_slice(&plcp(octetos, basica));
        h[46..52].copy_from_slice(&plcp(octetos, basica_respaldo));
        h[52..54].copy_from_slice(&de_control(basica_respaldo).to_le_bytes());
        h[19] = codigo(basica);
        if es_ofdm(basica) {
            extra |= EXTRA_RTS_OFDM;
        }
        if es_ofdm(basica_respaldo) {
            extra |= EXTRA_RTS_RESPALDO_OFDM;
        }
        if p.preambulo_corto {
            mac_ctl |= RTS_PREAMBULO_CORTO | RTS_PREAMBULO_CORTO_RESPALDO;
        }
    }
    h[0..4].copy_from_slice(&mac_ctl.to_le_bytes());
    h[20] = extra;
    Some(h)
}

/// Lo que el microcódigo dice de una trama recibida.
pub struct Recibida<'a> {
    /// La trama 802.11, sin FCS.
    pub trama: &'a [u8],
    pub tasa: Option<u16>,
    /// El byte de RSSI y las dos condiciones que lo corrigen.
    pub rssi: u8,
    pub ofdm: bool,
    pub tr: bool,
    pub canal: u8,
    pub fcs_mal: bool,
    pub descifrada: bool,
    /// La clave que probó y no pudo.
    pub mal_descifrada: bool,
    pub indice_clave: u8,
    pub reloj: u16,
}

const MAC_FCS_MAL: u32 = 0x0000_0001;
const MAC_RELLENO: u32 = 0x0000_0004;
const MAC_DESCIFRADO: u32 = 0x0000_0008;
const MAC_NO_DESCIFRADO: u32 = 0x0000_0010;

/// `cabecera` es la de recepción y `datos` lo que sigue: el PLCP y la trama.
/// Con `con_relleno`, los dos bytes de relleno van delante del PLCP.
pub fn recibida<'a>(formato: Formato, cabecera: &[u8], datos: &'a [u8], con_relleno: bool) -> Option<Recibida<'a>> {
    let palabra = |d: usize| cabecera.get(d..d + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let (estado_en, reloj_en) = if formato == Formato::V598 { (16, 20) } else { (12, 16) };
    let mac = u32::from(palabra(estado_en)?) | u32::from(palabra(estado_en + 2)?) << 16;
    let fisica0 = palabra(4)?;
    let fisica3 = palabra(10)?;
    let reloj = palabra(reloj_en)?;
    let canal = palabra(reloj_en + 2)?;
    let relleno = if con_relleno && mac & MAC_RELLENO != 0 { 2 } else { 0 };
    let desde = datos.get(relleno..)?;
    let primero = *desde.first()?;
    // Seis bytes de PLCP, la trama y sus cuatro de comprobación.
    let trama = desde.get(6..desde.len().checked_sub(4)?)?;
    if trama.len() < 10 {
        return None;
    }
    let ofdm = fisica0 & 3 == 1;
    Some(Recibida {
        trama,
        tasa: tasa_del_plcp(primero, ofdm),
        rssi: *cabecera.get(6)?,
        ofdm,
        tr: fisica3 & 0x0400 != 0,
        canal: ((canal & 0x07F8) >> 3) as u8,
        fcs_mal: mac & MAC_FCS_MAL != 0,
        descifrada: mac & MAC_DESCIFRADO != 0 && mac & MAC_NO_DESCIFRADO == 0,
        mal_descifrada: mac & MAC_NO_DESCIFRADO != 0,
        indice_clave: ((mac & 0x0000_07E0) >> 5) as u8,
        reloj,
    })
}

/// El estado de una trama enviada, como sale de sus dos registros.
pub struct Estado {
    pub cookie: u16,
    pub intentos: u8,
    pub rts: u8,
    pub intermedio: bool,
    pub de_agregacion: bool,
    pub acusada: bool,
    pub dormia: bool,
}

impl Estado {
    pub fn de(v0: u32) -> Estado {
        let t = v0 as u16;
        let motivo = (t >> 2) & 7;
        Estado {
            cookie: (v0 >> 16) as u16,
            intentos: (t >> 12) as u8,
            rts: ((t >> 8) & 0x0F) as u8,
            intermedio: t & 0x0040 != 0,
            de_agregacion: t & 0x0020 != 0,
            acusada: t & 0x0002 != 0,
            // Suprimida porque el destino avisó que dormía.
            dormia: motivo == 1,
        }
    }
}
