//! Las tramas 802.11: sus cabeceras y el paso de Ethernet a 802.11 y al revés.

use alloc::vec::Vec;

use controlador::familias::wifi::Mac;

/// Tipos (bits 2 y 3 del primer byte).
pub const GESTION: u8 = 0;
pub const CONTROL: u8 = 1;
pub const DATOS: u8 = 2;

/// Subtipos de gestión.
pub mod gestion {
    pub const PETICION_ASOCIACION: u8 = 0;
    pub const RESPUESTA_ASOCIACION: u8 = 1;
    pub const PETICION_REASOCIACION: u8 = 2;
    pub const RESPUESTA_REASOCIACION: u8 = 3;
    pub const PETICION_SONDA: u8 = 4;
    pub const RESPUESTA_SONDA: u8 = 5;
    pub const BALIZA: u8 = 8;
    pub const ATIM: u8 = 9;
    pub const DISOCIACION: u8 = 10;
    pub const AUTENTICACION: u8 = 11;
    pub const DESAUTENTICACION: u8 = 12;
    pub const ACCION: u8 = 13;
    pub const ACCION_SIN_ACUSE: u8 = 14;
}

/// Subtipos de control que se usan.
pub mod control {
    pub const PETICION_BLOQUE: u8 = 8;
    pub const PS_POLL: u8 = 10;
}

/// Bits del segundo byte.
pub const HACIA_DS: u8 = 0x01;
pub const DESDE_DS: u8 = 0x02;
pub const MAS_FRAGMENTOS: u8 = 0x04;
pub const REINTENTO: u8 = 0x08;
pub const DUERME: u8 = 0x10;
pub const MAS_DATOS: u8 = 0x20;
pub const PROTEGIDA: u8 = 0x40;
pub const ORDEN: u8 = 0x80;

/// Bits del subtipo de datos.
const NULA: u8 = 0x4;
const QOS: u8 = 0x8;

pub const DIFUSION: Mac = [0xff; 6];

pub fn es_grupo(m: &Mac) -> bool {
    m[0] & 1 != 0
}

/// La cabecera de una trama de datos o de gestión.
#[derive(Clone, Copy, Debug)]
pub struct Cabecera {
    pub tipo: u8,
    pub subtipo: u8,
    pub banderas: u8,
    /// El receptor, el transmisor y la tercera dirección.
    pub a1: Mac,
    pub a2: Mac,
    pub a3: Mac,
    pub a4: Option<Mac>,
    /// Número de fragmento (4 bits) y de secuencia (12).
    pub fragmento: u8,
    pub secuencia: u16,
    pub qos: Option<u16>,
    /// Bytes que ocupa, con el control HT.
    pub largo: usize,
}

fn mac(d: &[u8], en: usize) -> Option<Mac> {
    d.get(en..en + 6)?.try_into().ok()
}

fn u16le(d: &[u8], en: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(en..en + 2)?.try_into().ok()?))
}

/// Tipo y subtipo, que tienen todas.
pub fn tipo_de(d: &[u8]) -> Option<(u8, u8)> {
    let b = *d.first()?;
    // Los dos bits bajos son la versión, que siempre es 0.
    (b & 3 == 0).then_some((b >> 2 & 3, b >> 4))
}

impl Cabecera {
    /// `None` si es de control, de otra versión o está cortada.
    pub fn leer(d: &[u8]) -> Option<Cabecera> {
        let (tipo, subtipo) = tipo_de(d)?;
        if tipo != GESTION && tipo != DATOS {
            return None;
        }
        let banderas = *d.get(1)?;
        let sc = u16le(d, 22)?;
        let mut largo = 24;
        let mut a4 = None;
        let mut qos = None;
        if tipo == DATOS {
            if banderas & (HACIA_DS | DESDE_DS) == HACIA_DS | DESDE_DS {
                a4 = Some(mac(d, largo)?);
                largo += 6;
            }
            if subtipo & QOS != 0 {
                qos = Some(u16le(d, largo)?);
                largo += 2;
            }
        }
        if banderas & ORDEN != 0 && (tipo == GESTION || qos.is_some()) {
            largo += 4;
        }
        if d.len() < largo {
            return None;
        }
        Some(Cabecera {
            tipo,
            subtipo,
            banderas,
            a1: mac(d, 4)?,
            a2: mac(d, 10)?,
            a3: mac(d, 16)?,
            a4,
            fragmento: (sc & 0xf) as u8,
            secuencia: sc >> 4,
            qos,
            largo,
        })
    }

    pub fn protegida(&self) -> bool {
        self.banderas & PROTEGIDA != 0
    }

    pub fn duerme(&self) -> bool {
        self.banderas & DUERME != 0
    }

    pub fn tid(&self) -> Option<u8> {
        self.qos.map(|q| (q & 0xf) as u8)
    }

    /// Lleva datos (no es una nula).
    pub fn con_datos(&self) -> bool {
        self.tipo == DATOS && self.subtipo & NULA == 0
    }

    pub fn amsdu(&self) -> bool {
        self.qos.is_some_and(|q| q & 0x80 != 0)
    }

    /// Destino y origen verdaderos de una trama de datos.
    pub fn extremos(&self) -> (Mac, Mac) {
        match self.banderas & (HACIA_DS | DESDE_DS) {
            0 => (self.a1, self.a2),
            HACIA_DS => (self.a3, self.a2),
            DESDE_DS => (self.a1, self.a3),
            _ => (self.a3, self.a4.unwrap_or(self.a2)),
        }
    }
}

/// La cabecera de una de gestión: 24 bytes con la secuencia en 0.
pub fn cabecera_gestion(subtipo: u8, a1: &Mac, a2: &Mac, a3: &Mac) -> Vec<u8> {
    let mut t = Vec::with_capacity(256);
    t.extend_from_slice(&[subtipo << 4 | GESTION << 2, 0, 0, 0]);
    t.extend_from_slice(a1);
    t.extend_from_slice(a2);
    t.extend_from_slice(a3);
    t.extend_from_slice(&[0, 0]);
    t
}

/// Le pone el número de secuencia a una trama.
pub fn numerar(t: &mut [u8], secuencia: u16, fragmento: u8) {
    if let Some(d) = t.get_mut(22..24) {
        d.copy_from_slice(&(secuencia << 4 | u16::from(fragmento & 0xf)).to_le_bytes());
    }
}

/// Una nula: avisa si se va a dormir. Con TID, es de QoS.
pub fn nula(bssid: &Mac, propia: &Mac, duerme: bool, tid: Option<u8>) -> Vec<u8> {
    let subtipo = NULA | if tid.is_some() { QOS } else { 0 };
    let mut t = cabecera_gestion(0, bssid, propia, bssid);
    t[0] = subtipo << 4 | DATOS << 2;
    t[1] = HACIA_DS | if duerme { DUERME } else { 0 };
    if let Some(tid) = tid {
        t.extend_from_slice(&[tid & 0xf, 0]);
    }
    t
}

/// Pide una trama guardada. Los dos bits altos del AID van en 1.
pub fn ps_poll(bssid: &Mac, propia: &Mac, aid: u16) -> Vec<u8> {
    let mut t = alloc::vec![control::PS_POLL << 4 | CONTROL << 2, 0];
    t.extend_from_slice(&(aid | 0xc000).to_le_bytes());
    t.extend_from_slice(bssid);
    t.extend_from_slice(propia);
    t
}

/// Pide que se acuse hasta `secuencia`: con ella el otro lado suelta lo que
/// guardaba por orden (BlockAckReq comprimida).
pub fn peticion_bloque(a: &Mac, de: &Mac, tid: u8, secuencia: u16) -> Vec<u8> {
    let mut t = alloc::vec![control::PETICION_BLOQUE << 4 | CONTROL << 2, 0, 0, 0];
    t.extend_from_slice(a);
    t.extend_from_slice(de);
    t.extend_from_slice(&(u16::from(tid & 0xf) << 12 | 0x0004).to_le_bytes());
    t.extend_from_slice(&(secuencia << 4).to_le_bytes());
    t
}

/// Quién la mandó, el TID y la secuencia de una BlockAckReq comprimida.
pub fn leer_peticion_bloque(d: &[u8]) -> Option<(Mac, u8, u16)> {
    if tipo_de(d)? != (CONTROL, control::PETICION_BLOQUE) {
        return None;
    }
    let c = u16le(d, 16)?;
    (c & 0x0002 == 0).then_some((mac(d, 10)?, (c >> 12) as u8, u16le(d, 18)? >> 4))
}

/// Quién duerme y su AID.
pub fn leer_ps_poll(d: &[u8]) -> Option<(Mac, u16)> {
    if tipo_de(d)? != (CONTROL, control::PS_POLL) {
        return None;
    }
    Some((mac(d, 10)?, u16le(d, 2)? & 0x3fff))
}

// --- Ethernet ----------------------------------------------------------------------------------

/// Las cabeceras LLC/SNAP: la de RFC 1042 y la de túnel, que llevan los protocolos
/// con traducción propia (AARP e IPX).
const SNAP: [u8; 6] = [0xaa, 0xaa, 0x03, 0, 0, 0];
const SNAP_TUNEL: [u8; 6] = [0xaa, 0xaa, 0x03, 0, 0, 0xf8];
const AARP: [u8; 2] = [0x80, 0xf3];
const IPX: [u8; 2] = [0x81, 0x37];

/// Hacia dónde va una trama de datos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sentido {
    /// De una estación a su punto.
    AlPunto,
    /// De un punto a su estación.
    DelPunto,
}

/// Convierte una Ethernet en una de datos 802.11, con `hueco` bytes delante, y con
/// QoS si hay TID. No cifra ni numera.
pub fn de_ethernet(e: &[u8], sentido: Sentido, bssid: &Mac, propia: &Mac, tid: Option<u8>, hueco: usize) -> Option<Vec<u8>> {
    let destino = mac(e, 0)?;
    let origen = mac(e, 6)?;
    let resto = e.get(12..)?;
    let tipo = u16::from_be_bytes([*resto.first()?, *resto.get(1)?]);
    let mut t = Vec::with_capacity(hueco + e.len() + 64);
    t.resize(hueco, 0);
    t.push((if tid.is_some() { QOS } else { 0 }) << 4 | DATOS << 2);
    let (banderas, a1, a2, a3) = match sentido {
        Sentido::AlPunto => (HACIA_DS, bssid, propia, &destino),
        Sentido::DelPunto => (DESDE_DS, &destino, bssid, &origen),
    };
    t.push(banderas);
    t.extend_from_slice(&[0, 0]);
    t.extend_from_slice(a1);
    t.extend_from_slice(a2);
    t.extend_from_slice(a3);
    t.extend_from_slice(&[0, 0]);
    if let Some(tid) = tid {
        t.extend_from_slice(&[tid & 0xf, 0]);
    }
    poner_llc(&mut t, tipo, resto)?;
    Some(t)
}

/// Lo que va tras las direcciones de una Ethernet, como cuerpo de un MSDU.
fn poner_llc(t: &mut Vec<u8>, tipo: u16, resto: &[u8]) -> Option<()> {
    if tipo >= 0x0600 {
        t.extend_from_slice(if resto[..2] == AARP || resto[..2] == IPX { &SNAP_TUNEL } else { &SNAP });
        t.extend_from_slice(resto);
    } else {
        // Un largo: la trama ya trae su LLC.
        t.extend_from_slice(resto.get(2..2 + usize::from(tipo))?);
    }
    Some(())
}

/// Arma una Ethernet con el cuerpo de un MSDU.
pub fn a_ethernet(destino: &Mac, origen: &Mac, cuerpo: &[u8]) -> Vec<u8> {
    let mut e = Vec::with_capacity(cuerpo.len() + 14);
    e.extend_from_slice(destino);
    e.extend_from_slice(origen);
    let tipo = cuerpo.get(6..8);
    let quitar = match (cuerpo.get(..6), tipo) {
        (Some(c), Some(t)) => (c == SNAP && t != AARP && t != IPX) || c == SNAP_TUNEL,
        _ => false,
    };
    if quitar {
        e.extend_from_slice(&cuerpo[6..]);
    } else {
        e.extend_from_slice(&(cuerpo.len().min(0x05dc) as u16).to_be_bytes());
        e.extend_from_slice(cuerpo);
    }
    e
}

/// Separa un A-MSDU en tramas Ethernet. `None` si está mal formado; también si la
/// primera parte empieza como un LLC, que es como se ve una trama normal a la que
/// alguien le puso el bit de A-MSDU (CVE-2020-24588).
pub fn separar_amsdu(mut d: &[u8]) -> Option<Vec<Vec<u8>>> {
    if d.starts_with(&SNAP) {
        return None;
    }
    let mut lista = Vec::new();
    loop {
        let largo = usize::from(u16::from_be_bytes([*d.get(12)?, *d.get(13)?]));
        lista.push(a_ethernet(&mac(d, 0)?, &mac(d, 6)?, d.get(14..14 + largo)?));
        // Todas menos la última se rellenan a 4 bytes.
        match d.get((14 + largo).next_multiple_of(4)..) {
            Some(resto) if !resto.is_empty() => d = resto,
            _ => return Some(lista),
        }
    }
}

/// Junta varias Ethernet como cuerpo de un A-MSDU, si caben en `maximo`.
pub fn juntar_amsdu(tramas: &[&[u8]], maximo: usize) -> Option<Vec<u8>> {
    let mut t = Vec::new();
    for e in tramas {
        t.resize(t.len().next_multiple_of(4), 0);
        let inicio = t.len();
        t.extend_from_slice(e.get(..12)?);
        t.extend_from_slice(&[0, 0]);
        let resto = e.get(12..).filter(|r| r.len() >= 2)?;
        poner_llc(&mut t, u16::from_be_bytes([resto[0], resto[1]]), resto)?;
        let largo = u16::try_from(t.len() - inicio - 14).ok()?;
        t[inicio + 12..inicio + 14].copy_from_slice(&largo.to_be_bytes());
        if t.len() > maximo {
            return None;
        }
    }
    Some(t)
}

/// La prioridad 802.1D de una Ethernet: la de su etiqueta VLAN o la del DSCP
/// (RFC 8325). Los de red (ARP, DHCP y 802.1X) van como normales.
pub fn prioridad(e: &[u8]) -> u8 {
    let dscp = match e.get(12..14) {
        Some([0x81, 0x00]) => return e.get(14).map_or(0, |b| b >> 5),
        Some([0x08, 0x00]) => e.get(15).map(|b| b >> 2),
        Some([0x86, 0xdd]) => e.get(14..16).map(|b| (b[0] << 4 | b[1] >> 4) >> 2),
        _ => None,
    };
    match dscp {
        // Voz (EF y VOICE-ADMIT).
        Some(44 | 46) => 6,
        // Señalización.
        Some(40) => 5,
        // Videoconferencia, video en vivo y difusión de video.
        Some(34 | 36 | 38 | 32 | 26 | 28 | 30 | 24) => 4,
        // Datos con poca espera (AF2x).
        Some(18 | 20 | 22) => 3,
        // Control de la red.
        Some(48 | 56) => 7,
        // Fondo (CS1 y LE).
        Some(8 | 1) => 1,
        _ => 0,
    }
}
