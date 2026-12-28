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

/// Dónde va una trama dentro de un A-MPDU (bits 9 y 10).
const AGREGADO_SHIFT: u32 = 9;

// Palabra de la capa física.
const FISICA_OFDM: u16 = 0x0001;
const FISICA_HT: u16 = 0x0002;
const FISICA_CORTO: u16 = 0x0010;
pub const FISICA_ANTENA_AUTO: u16 = 0x00C0;
/// Los bits de la antena en el control de la capa física.
pub const FISICA_ANTENA: u16 = 0x03C0;
const ANTENAS_SHIFT: u16 = 6;

// Segunda palabra de la capa física (las N en adelante): el ancho en los bits 0
// a 2, el modo de cadenas en 3 a 5 y la modulación en el byte alto.
const ANCHO_20: u16 = 2;
const MODO_SHIFT: u16 = 3;
const MODO_SISO: u16 = 0;
const MODO_CDD: u16 = 1;
const MODO_SDM: u16 = 3;

/// Bit del cuarto byte del PLCP de HT que dice que es un A-MPDU.
const PLCP_AGREGADO: u8 = 0x08;
const PLCP_GI_CORTO: u8 = 0x80;

// Clases de codificación de las demás tasas.
const EXTRA_RESPALDO_OFDM: u8 = 0x01;
const EXTRA_RTS_OFDM: u8 = 0x04;
const EXTRA_RTS_RESPALDO_OFDM: u8 = 0x10;

pub fn es_ofdm(x100k: u16) -> bool {
    !matches!(x100k, 10 | 20 | 55 | 110)
}

/// A qué tasa sale una trama.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rapidez {
    /// Las de 802.11b y g, en unidades de 100 kbit/s.
    Legada(u16),
    /// HT a 20 MHz: el MCS y si va con intervalo de guarda corto.
    Mcs { mcs: u8, corto: bool },
}

/// Cuánto rinde cada MCS de un flujo a 20 MHz, en kbit/s.
const MCS_KBPS: [u32; 8] = [6500, 13000, 19500, 26000, 39000, 52000, 58500, 65000];
/// La modulación y el código de cada uno, como los pide la capa física.
const MCS_MODULACION: [u8; 8] = [0x00, 0x08, 0x0A, 0x10, 0x12, 0x19, 0x1A, 0x1C];

impl Rapidez {
    pub fn kbps(self) -> u32 {
        match self {
            Rapidez::Legada(x) => u32::from(x) * 100,
            Rapidez::Mcs { mcs, corto } => {
                let base = MCS_KBPS[usize::from(mcs & 7)] * (u32::from(mcs / 8) + 1);
                if corto { base * 10 / 9 } else { base }
            }
        }
    }

    /// La legada a cuyo paso va la respuesta del otro y la protección.
    pub fn legada_equivalente(self) -> u16 {
        match self {
            Rapidez::Legada(x) => x,
            Rapidez::Mcs { mcs, .. } => [60, 120, 180, 240, 360, 480, 540, 540][usize::from(mcs & 7)],
        }
    }

    fn es_ofdm(self) -> bool {
        match self {
            Rapidez::Legada(x) => es_ofdm(x),
            Rapidez::Mcs { .. } => true,
        }
    }

    /// El byte que el envío lleva como tasa principal: el código del PLCP o el
    /// MCS.
    fn codigo(self) -> u8 {
        match self {
            Rapidez::Legada(x) => codigo(x),
            Rapidez::Mcs { mcs, .. } => mcs,
        }
    }

    /// El modo de cadenas con `cadenas` antenas de envío (un bit cada una).
    fn modo(self, cadenas: u8) -> u16 {
        match self {
            Rapidez::Legada(x) if !es_ofdm(x) => MODO_SISO,
            Rapidez::Mcs { mcs, .. } if mcs >= 8 => MODO_SDM,
            _ if cadenas.count_ones() > 1 => MODO_CDD,
            _ => MODO_SISO,
        }
    }

    /// La segunda palabra de la capa física.
    fn fisica1(self, cadenas: u8, lcn: bool) -> u16 {
        let modo = if lcn { MODO_SISO } else { self.modo(cadenas) };
        let modulacion = match self {
            Rapidez::Mcs { mcs, .. } => MCS_MODULACION[usize::from(mcs & 7)] | (mcs / 8) << 6,
            Rapidez::Legada(x) => match x {
                20 => 0x08,
                55 => 0x10,
                110 => 0x18,
                90 => 0x02,
                120 => 0x08,
                180 => 0x0A,
                240 => 0x10,
                360 => 0x12,
                480 => 0x19,
                540 => 0x1A,
                _ => 0x00,
            },
        };
        // Las CCK de la LCN van como las legadas, sin tabla propia.
        ANCHO_20 | modo << MODO_SHIFT | u16::from(modulacion) << 8
    }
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

/// El PLCP de una trama a la tasa que sea. `agregado`: `bytes` es el largo de
/// todo un A-MPDU.
pub fn plcp_de(bytes: usize, r: Rapidez, agregado: bool) -> [u8; 6] {
    match r {
        Rapidez::Legada(x) => plcp(bytes, x),
        Rapidez::Mcs { mcs, corto } => {
            let l = (bytes.min(0xFFFF) as u16).to_le_bytes();
            let mut cuarto = 0x07;
            if agregado {
                cuarto |= PLCP_AGREGADO;
            }
            if corto {
                cuarto |= PLCP_GI_CORTO;
            }
            [mcs, l[0], l[1], cuarto, 0, 0]
        }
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

/// Microsegundos en el aire a la tasa que sea.
fn dura_en_el_aire(bytes: usize, r: Rapidez, corto: bool) -> u32 {
    match r {
        Rapidez::Legada(x) => en_el_aire(bytes, x, corto),
        Rapidez::Mcs { mcs, corto } => {
            // Preámbulo mixto: 20 µs de la parte vieja, HT-SIG, HT-STF y un
            // HT-LTF por flujo; símbolos de 4 µs (3,6 con guarda corta).
            let preambulo = 32 + 4 * (u32::from(mcs / 8) + 1);
            let por_simbolo = Rapidez::Mcs { mcs, corto: false }.kbps() * 4 / 1000;
            let simbolos = (16 + 6 + 8 * bytes as u32).div_ceil(por_simbolo.max(1));
            preambulo + if corto { (simbolos * 36).div_ceil(10) } else { 4 * simbolos } + 6
        }
    }
}

/// El largo que dice la señal vieja delante de una trama HT en modo mixto: el de
/// una de 6 Mbit/s que dure lo mismo.
fn largo_de_senal(bytes: usize, mcs: u8) -> u16 {
    let kbps = Rapidez::Mcs { mcs, corto: false }.kbps();
    let simbolos = ((16 + 8 * bytes as u32 + 6) * 1000).div_ceil(kbps * 4) + u32::from(mcs / 8) + 1 + 3;
    a_u16(3 * simbolos - 3)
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

/// Lo de la radio que cambia la cabecera.
#[derive(Clone, Copy)]
pub struct Radio {
    /// Capa física de 802.11n en adelante.
    pub n: bool,
    /// La cabecera lleva la segunda palabra de capa física (LP, LCN y N).
    pub segunda: bool,
    /// Sin modos de varias cadenas ni selección de antena (LCN).
    pub lcn: bool,
    /// Las antenas de envío, un bit cada una.
    pub cadenas: u8,
    /// La antena pedida en las capas anteriores a N, ya en su sitio.
    pub antena: u16,
}

pub struct Plan {
    pub radio: Radio,
    pub tasa: Rapidez,
    pub respaldo: Rapidez,
    /// Su lugar en un A-MPDU: 1 la primera, 2 las del medio, 3 la última.
    pub agregado: Option<u8>,
    /// Bytes de todo el A-MPDU, solo en la primera.
    pub total: Option<usize>,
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
    // Un A-MPDU se contesta con un acuse por bloques de 32 bytes.
    let largo_de_acuse = if p.agregado.is_some() { 32 } else { 14 };
    let ack = |tasa: Rapidez| en_el_aire(largo_de_acuse, de_respuesta(tasa.legada_equivalente()), p.preambulo_corto);
    let dura = |tasa: Rapidez| if acuse { a_u16(SIFS_US + ack(tasa)) } else { 0 };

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
    let en_medio = matches!(p.agregado, Some(2 | 3)) && p.total.is_none();
    if trama.get(22).is_none_or(|f| f & 0x0F == 0) && !en_medio {
        mac_ctl |= PRIMER_FRAGMENTO;
    }
    if let Some(lugar) = p.agregado {
        mac_ctl |= u32::from(lugar) << AGREGADO_SHIFT;
    }
    // Las clases de codificación: 0 CCK, 1 OFDM, 2 HT.
    let clase = |r: Rapidez| -> u8 {
        match r {
            Rapidez::Mcs { .. } => 2,
            Rapidez::Legada(x) => u8::from(es_ofdm(x)),
        }
    };
    let mut extra = clase(p.respaldo);
    if p.preambulo_corto && matches!(p.respaldo, Rapidez::Legada(_)) {
        mac_ctl |= RESPALDO_PREAMBULO_CORTO;
    }

    h[4..6].copy_from_slice(&trama[0..2]);
    let mut fisica = match p.tasa {
        Rapidez::Mcs { .. } => FISICA_HT,
        Rapidez::Legada(x) if es_ofdm(x) => FISICA_OFDM,
        Rapidez::Legada(_) => 0,
    };
    if p.preambulo_corto && matches!(p.tasa, Rapidez::Legada(20 | 55 | 110)) {
        fisica |= FISICA_CORTO;
    }
    fisica |= if p.radio.lcn {
        0
    } else if p.radio.n {
        u16::from(p.radio.cadenas) << ANTENAS_SHIFT
    } else {
        p.radio.antena
    };
    h[8..10].copy_from_slice(&fisica.to_le_bytes());
    if p.radio.segunda {
        let cadenas = p.radio.cadenas;
        h[10..12].copy_from_slice(&p.tasa.fisica1(cadenas, p.radio.lcn).to_le_bytes());
        h[12..14].copy_from_slice(&p.respaldo.fisica1(cadenas, p.radio.lcn).to_le_bytes());
    }
    h[18] = p.tasa.codigo();
    h[21] = p.canal;
    if let Some(c) = p.clave {
        mac_ctl |= u32::from(c.indice) << INDICE_CLAVE_SHIFT & 0x0FF0_0000;
        mac_ctl |= u32::from(c.algoritmo) << ALGORITMO_SHIFT & 0x0007_0000;
        let iv = trama.get(largo..largo + c.iv.min(16))?;
        h[22..22 + iv.len()].copy_from_slice(iv);
    }
    h[38..44].copy_from_slice(&ra);
    h[54..60].copy_from_slice(&plcp_de(bytes, p.respaldo, p.agregado.is_some()));
    h[60..62].copy_from_slice(&duracion_respaldo.to_le_bytes());
    // El largo de la señal vieja en las HT, de todo el agregado en la primera.
    let en_el_aire_van = p.total.unwrap_or(bytes);
    if let Rapidez::Mcs { mcs, .. } = p.tasa {
        h[62..64].copy_from_slice(&largo_de_senal(en_el_aire_van, mcs).to_le_bytes());
    }
    if let Rapidez::Mcs { mcs, .. } = p.respaldo {
        h[64..66].copy_from_slice(&largo_de_senal(en_el_aire_van, mcs).to_le_bytes());
    }

    // Dónde caen la cookie, el PLCP del RTS, el RTS y el PLCP principal.
    let (cookie_en, rts_plcp, rts_trama, plcp_en) = match formato {
        Formato::V598 => (76, 88, 94, 112),
        Formato::V410 => (76, 80, 86, 104),
        Formato::V351 => (72, 76, 82, 100),
    };
    h[cookie_en..cookie_en + 2].copy_from_slice(&p.cookie.to_le_bytes());
    h[plcp_en..plcp_en + 6].copy_from_slice(&plcp_de(en_el_aire_van, p.tasa, p.total.is_some()));

    if (p.rts || p.cts) && !control {
        mac_ctl |= TRAMA_LARGA;
        let equivalente = p.tasa.legada_equivalente();
        let basica = if p.tasa.es_ofdm() { 240 } else { 110.min(equivalente.max(20)) };
        let basica_respaldo = respaldo(basica);
        let de_control = |rate: u16| {
            // El CTS, los datos y su acuse, con sus separaciones.
            let datos = dura_en_el_aire(en_el_aire_van, p.tasa, p.preambulo_corto);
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
        if p.radio.segunda {
            let cadenas = p.radio.cadenas;
            h[14..16].copy_from_slice(&Rapidez::Legada(basica).fisica1(cadenas, p.radio.lcn).to_le_bytes());
            h[16..18].copy_from_slice(&Rapidez::Legada(basica_respaldo).fisica1(cadenas, p.radio.lcn).to_le_bytes());
        }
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
    pub tasa: Option<Rapidez>,
    /// Las palabras que el microcódigo anota de la capa física (las dos últimas,
    /// solo desde la versión 598).
    pub estado: [u16; 6],
    pub ofdm: bool,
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
    let mut estado = [0u16; 6];
    let cuantas = if formato == Formato::V598 { 6 } else { 4 };
    for (i, p) in estado.iter_mut().enumerate().take(cuantas) {
        *p = palabra(4 + 2 * i)?;
    }
    let fisica0 = estado[0];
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
    let ofdm = fisica0 & 3 != 0;
    let tasa = if fisica0 & 3 == 2 {
        // HT-SIG: el MCS en los 7 bits bajos y el intervalo corto en el cuarto.
        let corto = desde.get(3).is_some_and(|b| b & PLCP_GI_CORTO != 0);
        Some(Rapidez::Mcs { mcs: primero & 0x7F, corto })
    } else {
        tasa_del_plcp(primero, ofdm).map(Rapidez::Legada)
    };
    Some(Recibida {
        trama,
        tasa,
        estado,
        ofdm,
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
    /// Por qué el microcódigo la suprimió (0: no la suprimió).
    pub motivo: u8,
}

impl Estado {
    /// Si tiene sentido volver a mandar lo que no se acusó.
    pub fn reintentable(&self) -> bool {
        // Ni las suprimidas por canal equivocado ni las que vencieron.
        !matches!(self.motivo, 4 | 5)
    }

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
            motivo: motivo as u8,
        }
    }
}
