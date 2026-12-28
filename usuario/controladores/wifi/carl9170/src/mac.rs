//! Los registros del MAC del AR9170: arranque, colas EDCA, modo, direcciones,
//! tiempos, tasas de control, relojes de baliza y potencia de los acuses (I-096).

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::{Edca, Mac};

use crate::enlace::Transporte;

const MAC: u32 = 0x1c_3000;
const BCN_PERIOD: u32 = MAC + 0x520;
const PRETBTT: u32 = MAC + 0x524;
const MAC_ADDR: u32 = MAC + 0x610;
const BSSID: u32 = MAC + 0x618;
const GROUP_HASH_L: u32 = MAC + 0x624;
const GROUP_HASH_H: u32 = MAC + 0x628;
const RX_TIMEOUT: u32 = MAC + 0x62c;
const BASIC_RATE: u32 = MAC + 0x630;
const MANDATORY_RATE: u32 = MAC + 0x634;
const RTS_CTS_RATE: u32 = MAC + 0x638;
const DYNAMIC_SIFS_ACK: u32 = MAC + 0x658;
const SNIFFER: u32 = MAC + 0x674;
const ENCRYPTION: u32 = MAC + 0x678;
const FRAMETYPE_FILTER: u32 = MAC + 0x68c;
const ACK_TPC: u32 = MAC + 0x694;
const SLOT_TIME: u32 = MAC + 0x6f0;
const CAM_MODE: u32 = MAC + 0x700;
const AC0_CW: u32 = MAC + 0xb00;
const AIFS_012: u32 = MAC + 0xb14;
const AIFS_234: u32 = MAC + 0xb18;
const RETRY_MAX: u32 = MAC + 0xb28;
const AC1_AC0_TXOP: u32 = MAC + 0xb44;
const AC3_AC2_TXOP: u32 = MAC + 0xb48;
const RTS_CTS_TPC: u32 = MAC + 0xbb4;
const CFEND_QOSNULL_TPC: u32 = MAC + 0xbb8;
const ACK_TABLE: u32 = MAC + 0xc00;
const RX_CONTROL: u32 = MAC + 0xc40;
pub const DMA_TRIGGER: u32 = MAC + 0xd30;
/// Disparo de la recepción en `DMA_TRIGGER`.
pub const DMA_RX: u32 = 1 << 8;
const BCN_PLCP: u32 = MAC + 0xd90;
const BCN_HT1: u32 = MAC + 0xda0;

const BCN_AP: u32 = 1 << 24;
const BCN_ENERGIA: u32 = 1 << 26;
const BCN_ESTACION: u32 = 1 << 27;
/// Cuántos ms antes de cada TBTT avisa el chip.
pub const ADELANTO_TBTT: u16 = 6;

/// La cola extra, de las balizas y lo que va detrás.
const EDCA_ESPECIAL: Edca = Edca { aifsn: 2, cw_min: 3, cw_max: 7, txop: 0, admision: false, uapsd: false };

pub fn iniciar(t: &mut Transporte) -> Result<(), Fallo> {
    t.escribir(&[
        // El MAC pasa a su interfaz propia.
        (0x1c_3600, 0x3),
        (MAC + 0x690, 0x40),
        (RETRY_MAX, 0),
        (FRAMETYPE_FILTER, 0xff00_ffff),
        (SNIFFER, 0x0200_0000),
        (MAC + 0x640, 0xc1f80),
        (MAC + 0x64c, 0x70),
        (MAC + 0x698, 0x0a14_4000),
        (SLOT_TIME, 9 << 10),
        // CF-End y CF-Ack a 24M.
        (MAC + 0xb2c, 0x5990_0000),
        (MAC + 0xb38, 0x201),
        (BCN_HT1, 0x0800_0170),
        (MAC + 0x63c, 0x105),
        (MAC + 0xb9c, 0x8000a),
        (MAC + 0xba0, 0x14_0a07),
        (FRAMETYPE_FILTER, 0x0500_ffff),
        (RX_CONTROL, 0x3),
        (BASIC_RATE, 0x150f),
        (MANDATORY_RATE, 0x150f),
        (RTS_CTS_RATE, 0x0003_0033),
        (ACK_TPC, 0x0400_3c1e),
        (MAC + 0xc50, 0xffff),
        (MAC + 0x680, 0x00f0_0008),
        (RX_TIMEOUT, 0),
        (MAC + 0xd7c, 0x11_0011),
        (MAC + 0xbb0, 0x4),
        // Sin las tramas CF-End.
        (MAC + 0xb30, 0x141e_0f48),
        (GROUP_HASH_L, u32::MAX),
        (GROUP_HASH_H, u32::MAX),
        (PRETBTT, 0),
        (BCN_PERIOD, 0),
    ])
}

/// Las colas, en el orden de `Acceso` (fondo, normal, video, voz).
pub fn colas(t: &mut Transporte, edca: &[Edca; 4]) -> Result<(), Fallo> {
    let c = [edca[0], edca[1], edca[2], edca[3], EDCA_ESPECIAL];
    let aifs = |i: usize| u32::from(c[i].aifsn) * 9 + 10;
    let txop = |i: usize| u32::from(c[i].txop);
    let mut v: Vec<(u32, u32)> = c
        .iter()
        .enumerate()
        .map(|(i, e)| (AC0_CW + 4 * i as u32, u32::from(e.cw_min) | u32::from(e.cw_max) << 16))
        .collect();
    v.extend_from_slice(&[
        (AIFS_012, aifs(0) | aifs(1) << 12 | aifs(2) << 24),
        (AIFS_234, aifs(2) >> 8 | aifs(3) << 4 | aifs(4) << 16),
        (AC1_AC0_TXOP, txop(0) | txop(1) << 16),
        (AC3_AC2_TXOP, txop(2) | txop(3) << 16 | txop(4) << 24),
    ]);
    t.escribir(&v)
}

fn direccion(registro: u32, mac: &Mac) -> [(u32, u32); 2] {
    [
        (registro, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]])),
        (registro + 4, u32::from(u16::from_le_bytes([mac[4], mac[5]]))),
    ]
}

/// Cómo se comporta el MAC respecto de la interfaz principal.
#[derive(Clone, Copy)]
pub struct Modo {
    pub punto: bool,
    pub mac: Mac,
    pub bssid: Mac,
    /// El chip no descifra: lo hace el servicio.
    pub descifrado_equipo: bool,
    /// Monitor: el chip no filtra por destinatario (ver `recepcion`).
    pub escucha: bool,
}

pub fn modo(t: &mut Transporte, m: &Modo) -> Result<(), Fallo> {
    let mut cam = 0xf << 24;
    cam |= if m.punto { 0xa1 } else { 0x2 };
    let mut cifrado = 0x70 | 1 << 2;
    if m.descifrado_equipo || m.escucha {
        cifrado |= 1 << 3;
    }
    let mut v = Vec::from(direccion(MAC_ADDR, &m.mac));
    v.extend_from_slice(&direccion(BSSID, &m.bssid));
    v.extend_from_slice(&[
        (SNIFFER, 0x0200_0000),
        (CAM_MODE, cam),
        (ENCRYPTION, cifrado),
        (RX_CONTROL, 0x3 | 1 << 28),
    ]);
    t.escribir(&v)
}

/// La dirección de una interfaz además de la principal, para que se la acuse.
pub fn otra_direccion(t: &mut Transporte, vif: u8, mac: &Mac) -> Result<(), Fallo> {
    if vif == 0 {
        return Ok(());
    }
    t.escribir(&direccion(ACK_TABLE + (u32::from(vif) - 1) * 8, mac))
}

pub fn ranura(t: &mut Transporte, corta: bool, es_5g: bool) -> Result<(), Fallo> {
    let us: u32 = if es_5g || corta { 9 } else { 20 };
    t.escribir(&[(SLOT_TIME, us << 10)])
}

/// Las tasas con que el chip contesta, según banda y ancho.
pub fn tasas_de_control(t: &mut Transporte, es_5g: bool, ht: bool, ancho_40: bool) -> Result<(), Fallo> {
    let sifs = if ancho_40 {
        0x010a
    } else if es_5g {
        0x104
    } else {
        0x105
    };
    let (rts, cts): (u32, u32) = if ht {
        (0x1da, 0x10a)
    } else if es_5g {
        (0x1bb, 0x10b)
    } else {
        (0x1b, 0x3)
    };
    t.escribir(&[(DYNAMIC_SIFS_ACK, sifs), (RTS_CTS_RATE, rts | cts << 16)])
}

/// `basicas` es la máscara sobre las tasas legadas (CCK en los bits 0 a 3).
pub fn tasas_basicas(t: &mut Transporte, basicas: u16, es_5g: bool) -> Result<(), Fallo> {
    let b = u32::from(basicas);
    let basicas = if es_5g { (b & 0xff0) << 4 } else { b & 0xf | (b & 0xff0) << 4 };
    let obligatorias = if es_5g { 0xff00 } else { 0xff0f };
    t.escribir(&[(BASIC_RATE, basicas), (MANDATORY_RATE, obligatorias)])
}

pub fn grupos_todos(t: &mut Transporte) -> Result<(), Fallo> {
    t.escribir(&[(GROUP_HASH_H, u32::MAX), (GROUP_HASH_L, u32::MAX)])
}

/// Relojes de baliza del punto de acceso; `None` los apaga.
pub fn balizas(t: &mut Transporte, puesta: Option<(u16, u8)>) -> Result<(), Fallo> {
    let (periodo, antes) = match puesta {
        Some((intervalo, dtim)) => {
            let intervalo = intervalo.max(15);
            let antes = u32::from(intervalo - ADELANTO_TBTT);
            (u32::from(intervalo) | u32::from(dtim.max(1)) << 16 | BCN_AP, antes | antes << 16)
        }
        None => (0, 0),
    };
    t.escribir(&[(PRETBTT, antes), (BCN_PERIOD, periodo)])
}

/// Relojes de baliza de una estación que ahorra energía.
pub fn balizas_de_estacion(t: &mut Transporte, intervalo: u16, dtim: u8) -> Result<(), Fallo> {
    let antes = u32::from(intervalo.saturating_sub(ADELANTO_TBTT));
    let periodo = u32::from(intervalo) | u32::from(dtim.max(1)) << 16 | BCN_ENERGIA | BCN_ESTACION;
    t.escribir(&[(PRETBTT, antes | antes << 16), (BCN_PERIOD, periodo)])
}

/// La potencia (medios dBm) y las cadenas de lo que el chip transmite solo:
/// acuses, RTS, CTS y CF-End.
pub fn potencia(t: &mut Transporte, potencia: u8, dos_cadenas: bool) -> Result<(), Fallo> {
    let p = u32::from(potencia & 0x3f);
    let c: u32 = if dos_cadenas { 5 } else { 1 };
    let par = p << 5 | c << 11 | p << 21 | c << 27;
    t.escribir(&[(ACK_TPC, 0x3c1e | p << 20 | c << 26), (RTS_CTS_TPC, par), (CFEND_QOSNULL_TPC, par)])
}

/// Cómo se modula la baliza: `plcp` de la tasa de menor velocidad de la banda.
pub fn modulacion_de_baliza(es_5g: bool, potencia: u8, dos_cadenas: bool, largo: usize) -> [(u32, u32); 2] {
    let cadenas: u32 = if dos_cadenas { 5 } else { 1 };
    // Antena 0 (y 1), control de potencia 7, potencia y máscara de cadenas.
    let mut ht1 = 1 << 8 | 7 << 4 | u32::from(potencia & 0x3f) << 21 | cadenas << 27;
    if dos_cadenas {
        ht1 |= 1 << 7;
    }
    let largo = largo as u32;
    let plcp = if es_5g {
        // 6M OFDM.
        0xb | (largo << 16) + 0x0010
    } else {
        // 1M CCK.
        (largo << (3 + 16)) + 0x0400
    };
    [(BCN_HT1, ht1), (BCN_PLCP, plcp)]
}
