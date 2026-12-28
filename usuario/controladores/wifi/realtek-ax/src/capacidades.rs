//! Lo que el chip anuncia de sí mismo y lo que se lee de lo que anuncian las
//! demás estaciones, en los bytes de los elementos `HT`, `VHT` y `HE`.
//!
//! Del conformado de haz se anuncia solo el lado que recibe: el chip contesta
//! los sondeos de quien conforma. En VHT, de una sola estación: para varias
//! hacen falta los grupos, que no llegan al módulo.

use alloc::vec::Vec;

use controlador::familias::wifi::{
    Ancho, Banda, CanalChip, Capacidades, CapacidadesBanda, Cifrado, Combinacion, EnlaceEstacion, Reparto, descarga,
    mhz_de, sabe,
};

use crate::haz;
use crate::red::Tasas;

/// Las estaciones que se llevan a la vez como punto de acceso.
pub const ESTACIONES: u8 = 32;

/// Lo del chip que cambia lo que se anuncia.
#[derive(Clone, Copy)]
pub struct Alcance {
    /// Tiene la banda de 6 GHz.
    pub seis: bool,
    /// Es 802.11be.
    pub be: bool,
    /// Llega a 160 MHz en 5 y 6 GHz.
    pub a_160: bool,
    /// Este corte no manda informes de canal con las portadoras de 16 en 16.
    pub sin_ng16: bool,
    /// Llega a 4096-QAM.
    pub qam_4096: bool,
    /// Puede tener dos enlaces a la vez de un mismo punto (MLO).
    pub dos_enlaces: bool,
}

/// Las dos cadenas que este ejemplar tiene para enviar y para recibir.
#[derive(Clone, Copy)]
pub struct Cadenas {
    pub tx: u8,
    pub rx: u8,
}

fn mapa_mcs(cadenas: u8, con: u16) -> u16 {
    // Dos bits por flujo; 3 es que no lo hay.
    (0..8).fold(0, |m, i| m | (if i < cadenas { con } else { 3 }) << (2 * i))
}

fn ht(c: Cadenas) -> [u8; 26] {
    let mut v = [0u8; 26];
    // LDPC, 40 MHz, intervalo corto, A-MSDU de 7935, CCK en 40 y STBC.
    let cap: u16 = 0x0001 | 0x0002 | 0x0020 | 0x0040 | 0x0080 | 1 << 8 | 0x0800 | 0x1000;
    v[..2].copy_from_slice(&cap.to_le_bytes());
    // A-MPDU de 64 KB sin separación entre MPDU.
    v[2] = 3;
    for i in 0..c.rx.min(4) {
        v[3 + usize::from(i)] = 0xff;
    }
    // El MCS 32 y la tasa mayor que se recibe.
    v[7] = 0x01;
    v[13..15].copy_from_slice(&(150 * u16::from(c.rx)).to_le_bytes());
    v[15] = 0x01;
    v
}

fn vht(c: Cadenas, a_160: bool) -> [u8; 12] {
    let mut v = [0u8; 12];
    // MPDU de 11454, LDPC, intervalo corto en 80, STBC, HTC y A-MPDU de 1 MB.
    let mut cap: u32 = 0x2 | 0x10 | 0x20 | 0x100 | 0x0040_0000 | 0x0380_0000;
    // Recibe haces de una estación, sondeada con hasta cuatro flujos.
    cap |= 0x1000 | 3 << 13;
    if c.tx > 1 {
        cap |= 0x80;
    }
    if a_160 {
        // 160 MHz y su intervalo corto.
        cap |= 0x4 | 0x40;
    }
    v[..4].copy_from_slice(&cap.to_le_bytes());
    // MCS 0 a 9, y la mayor tasa en el ancho mayor.
    let mayor: u16 = if a_160 { 867 } else { 433 };
    v[4..6].copy_from_slice(&mapa_mcs(c.rx, 2).to_le_bytes());
    v[6..8].copy_from_slice(&(mayor * u16::from(c.rx)).to_le_bytes());
    v[8..10].copy_from_slice(&mapa_mcs(c.tx, 2).to_le_bytes());
    v[10..12].copy_from_slice(&(mayor * u16::from(c.tx)).to_le_bytes());
    v
}

fn he(c: Cadenas, banda: Banda, a_160: bool, sin_ng16: bool) -> Vec<u8> {
    // MAC: HTC, relleno de 16 µs en las tramas de disparo, acuse de todo, BSR,
    // A-MPDU mayor, A-MSDU dentro de A-MPDU y disparo en HT y VHT.
    let mac = [0x01u8, 0x08, 0x02 | 0x08, 0x10, 0x40, 0x80];
    let a_160 = a_160 && banda != Banda::G2;
    // En 2,4 GHz, 40 MHz; en las otras, 40 y 80, y 160.
    let ancho = if banda == Banda::G2 { 0x02 } else if a_160 { 0x04 | 0x08 } else { 0x04 };
    let dos = if c.tx > 1 { 0x04 } else { 0 };
    let phy = [
        ancho,
        // Clase A, LDPC y HE-LTF con 0,8 µs.
        0x10 | 0x20 | 0x40,
        // NDP 4x con 3,2 µs y STBC.
        0x02 | 0x04 | 0x08,
        // DCM de hasta 16-QAM en los dos sentidos.
        0x18 | 0x03 | dos,
        // Recibe haces, sondeado con hasta cuatro flujos (en 160, aparte).
        0x01 | 0x0c | if a_160 { 0x60 } else { 0 },
        // Informes con las portadoras de 16 en 16.
        if sin_ng16 { 0 } else { 0x40 | 0x80 },
        // Los libros de códigos (4,2) y (7,5) y el informe pedido por disparo.
        0x01 | 0x02 | 0x04,
        // Factor de potencia y 4xLTF con 0,8 µs.
        0x02 | 0x04 | 0x08,
        // ER SU con 4x y 1x, DCM hasta 996 tonos y, con 160, los PPDU de 20 y
        // 80 MHz dentro de uno de 160.
        0x01 | 0x10 | 0x80 | if a_160 { 0x04 | 0x08 } else { 0 },
        // HE-SIG-B largo, 1024-QAM en unidades chicas, MU a todo el ancho y
        // relleno nominal de 16 µs.
        0x01 | 0x04 | 0x08 | 0x10 | 0x20 | 2 << 6,
        0x00,
    ];
    let mut v = Vec::with_capacity(25);
    v.extend_from_slice(&mac);
    v.extend_from_slice(&phy);
    // MCS 0 a 11, hasta 80 MHz y, aparte, en 160.
    for _ in 0..1 + usize::from(a_160) {
        v.extend_from_slice(&mapa_mcs(c.rx, 2).to_le_bytes());
        v.extend_from_slice(&mapa_mcs(c.tx, 2).to_le_bytes());
    }
    v
}

/// El elemento `HE 6 GHz Band Capabilities`: sin separación mínima entre MPDU,
/// A-MPDU de 1 MB, MPDU de 11454, sin ahorro por flujos y con el mismo
/// diagrama de antena al enviar y al recibir.
const HE_6GHZ: u16 = 7 << 3 | 2 << 6 | 3 << 9 | 0x1000 | 0x2000;

/// El elemento `EHT Capabilities` de los 802.11be, con los anchos que se
/// anuncian en HE.
fn eht(c: Cadenas, a_160: bool, qam_4096: bool) -> Vec<u8> {
    // MAC: MPDU de 7991. PHY: factor de potencia y relleno nominal de 20 µs.
    let mac = [1u8 << 6, 0];
    // Recibe haces: sondeo con 3,2 µs, hasta cuatro flujos (en 80 y en 160),
    // los libros de códigos, informes pedidos por disparo y una columna.
    let phy = [
        0x08 | 0x40 | 0x80,
        0x01 | if a_160 { 0x0c } else { 0 },
        0,
        0x08 | 0x10 | 0x20 | 0x40,
        0x04 | 1 << 4,
        3 << 4,
        0,
        0,
        0,
    ];
    // Flujos para MCS 0 a 9, 10 y 11, y 12 y 13 (los de 4096-QAM), hasta
    // 80 MHz y, aparte, en 160.
    let flujos = c.rx | c.tx << 4;
    let mapa = [flujos, flujos, if qam_4096 { flujos } else { 0 }];
    let mut v = Vec::with_capacity(17);
    v.extend_from_slice(&mac);
    v.extend_from_slice(&phy);
    for _ in 0..1 + usize::from(a_160) {
        v.extend_from_slice(&mapa);
    }
    v
}

fn banda(banda: Banda, c: Cadenas, chip: Alcance) -> CapacidadesBanda {
    let g5 = banda == Banda::G5;
    let seis = banda == Banda::G6;
    let numeros: Vec<u8> = if g5 {
        (36..=64).step_by(4).chain((100..=144).step_by(4)).chain((149..=177).step_by(4)).collect()
    } else if seis {
        (1..=233).step_by(4).collect()
    } else {
        (1..=14).collect()
    };
    let canales = numeros
        .into_iter()
        .filter_map(|n| mhz_de(banda, n))
        .map(|mhz| CanalChip { mhz, potencia_max: 20, limites: 0 })
        .collect();
    CapacidadesBanda {
        banda,
        canales,
        tasas: if g5 || seis { 0x0ff0 } else { 0x0fff },
        ht: (!seis).then(|| ht(c)),
        vht: g5.then(|| vht(c, chip.a_160)),
        he: Some(he(c, banda, chip.a_160, chip.sin_ng16)),
        he_6ghz: seis.then_some(HE_6GHZ),
        eht: chip.be.then(|| eht(c, chip.a_160 && (g5 || seis), chip.qam_4096)),
    }
}

/// Las de los chips que llegan a enviar: estación o punto de acceso.
pub fn de_radio(c: Cadenas, chip: Alcance) -> Capacidades {
    let mut bandas = alloc::vec![banda(Banda::G2, c, chip), banda(Banda::G5, c, chip)];
    if chip.seis {
        bandas.push(banda(Banda::G6, c, chip));
    }
    let antenas = |n: u8| if n >= 2 { 3 } else { 2 };
    Capacidades {
        reparto: Reparto::Equipo,
        descarga: descarga::TASA | descarga::AHORRO | descarga::BALIZA,
        sabe: sabe::PUNTO_ACCESO | sabe::MONITOR | sabe::INYECTAR | if chip.dos_enlaces { sabe::MULTIENLACE } else { 0 },
        bandas,
        cifrados: alloc::vec![Cifrado::Ccmp128, Cifrado::Ccmp256, Cifrado::Gcmp128, Cifrado::Gcmp256],
        combinaciones: alloc::vec![
            Combinacion { estaciones: 1, puntos: 0, total: 1, canales: 1 },
            Combinacion { estaciones: 0, puntos: 1, total: 1, canales: 1 },
        ],
        antenas_tx: antenas(c.tx),
        antenas_rx: antenas(c.rx),
        ventana_rx: 64,
        ventana_tx: 64,
        mtu_maximo: 2304,
        max_estaciones: u16::from(ESTACIONES),
        // Los dos a la vez (sin EMLSR), uno en cada banda base: el campo de
        // enlaces simultáneos cuenta desde 0.
        enlaces: if chip.dos_enlaces { 2 } else { 0 },
        eml: 0,
        mld: u16::from(chip.dos_enlaces),
        ..Capacidades::default()
    }
}

/// Los MCS que la otra punta recibe, según su mapa de dos bits por flujo, en
/// bloques de doce bits desde el 12.
fn mascara_mcs(mapa: u16, mayor: u32, paso: u32) -> u64 {
    let mut m = 0u64;
    for flujo in 0..4u32 {
        let tope = match (mapa >> (2 * flujo)) & 3 {
            2 => mayor,
            1 => mayor - paso,
            0 => mayor - 2 * paso,
            _ => continue,
        };
        m |= ((1u64 << (tope + 1)) - 1) << (12 * (flujo + 1));
    }
    m
}

fn par(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b.get(i).copied().unwrap_or(0), b.get(i + 1).copied().unwrap_or(0)])
}

/// Cuánto ocupan los mapas de MCS del EHT de la otra punta, según los anchos
/// que anuncia en HE (20 MHz solos: 4 bytes; si no, 3 por cada ancho).
fn largo_de_mapas_eht(he: &[u8], eht: &[u8]) -> usize {
    let anchos = he.get(6).copied().unwrap_or(0);
    if anchos & 0x02 != 0 {
        return 3;
    }
    let extra = eht.get(2).is_some_and(|&b| b & 0x02 != 0);
    let n = usize::from(anchos & 0x04 != 0) + usize::from(anchos & 0x08 != 0) + usize::from(extra);
    if n == 0 { 4 } else { 3 * n }
}

/// Los MCS de EHT que la otra punta recibe, a 160 MHz o a 80 o menos:
/// dieciséis bits por flujo desde el 12.
fn mascara_eht(he: &[u8], eht: &[u8], en_160: bool) -> u64 {
    let solo_20 = he.get(6).is_some_and(|&b| b & 0x1e == 0) && largo_de_mapas_eht(he, eht) == 4;
    // El mayor MCS de cada byte del mapa.
    let topes: &[u32] = if solo_20 { &[7, 9, 11, 13] } else { &[9, 11, 13] };
    // El juego de 160 va tras el de 80, si lo trae.
    let desde = if en_160 && !solo_20 && eht.len() >= 17 { 14 } else { 11 };
    let mapas = eht.get(desde..).unwrap_or(&[]);
    let mut m = 0u64;
    for (&tope, &b) in topes.iter().zip(mapas) {
        for flujo in 0..u32::from(b & 0x0f).min(3) {
            m |= ((1u64 << (tope + 1)) - 1) << (12 + 16 * flujo);
        }
    }
    m
}

/// Las tasas entre las que el firmware puede elegir para una estación.
pub fn tasas_para(e: &EnlaceEstacion, macid: u8, banda: Banda, c: Cadenas, ancho_del_canal: u8) -> Tasas {
    const CCK: u64 = 0x00f;
    const OFDM: u64 = 0xff0;
    let ancho = match e.ancho {
        Ancho::M40 => 1u8,
        Ancho::M80 | Ancho::M80Mas80 => 2,
        Ancho::M160 | Ancho::M320 => 3,
        _ => 0,
    }
    .min(ancho_del_canal);
    let mut t = Tasas {
        macid,
        ancho,
        haz: haz::conforma(e),
        banda: match banda {
            Banda::G2 => 0,
            Banda::G5 => 1,
            _ => 2,
        },
        flujos_menos_uno: e.flujos.max(1).min(c.tx.max(1)) - 1,
        ..Tasas::default()
    };
    let mut mascara = u64::from(e.tasas) & if banda == Banda::G2 { CCK | OFDM } else { OFDM };
    let mut modos = 0u8;
    if mascara & CCK != 0 {
        modos |= 1;
    }
    if mascara & OFDM != 0 {
        modos |= 2;
    }
    // Las de 1SS, 2SS, etc. de cada modo, para quedarse con las cadenas que hay.
    let cadenas = u32::from(c.tx.clamp(1, 4));
    let bloques = |base: u64| (0..cadenas).fold(0u64, |m, f| m | base << (12 * f));
    let mut altas = None;
    let he = e.he.as_deref().filter(|h| h.len() >= 21);
    if let Some(h) = he {
        t.he = true;
        let phy = |i: usize| h.get(6 + i).copied().unwrap_or(0);
        t.dcm = phy(3) & 0x18 != 0;
        if let Some(x) = e.eht.as_deref().filter(|x| x.len() >= 14) {
            modos |= 1 << 5;
            mascara |= mascara_eht(h, x, ancho == 3);
            altas = Some((0..cadenas).fold(0u64, |m, f| m | 0xfff << (12 + 16 * f)));
        } else {
            modos |= 1 << 4;
            mascara |= mascara_mcs(par(h, 17), 11, 2);
            altas = Some(bloques(0xfff << 12));
            t.ldpc = phy(1) & 0x20 != 0;
            t.stbc = phy(2) & 0x08 != 0;
        }
    } else if let Some(v) = &e.vht {
        modos |= 1 << 3;
        let cap = u32::from_le_bytes([v[0], v[1], v[2], v[3]]);
        let (mayor, sgi) = if ancho == 0 { (8, e.ht.is_some_and(|h| h[0] & 0x20 != 0)) } else { (9, false) };
        mascara |= mascara_mcs(par(v, 4), mayor, 1);
        altas = Some(bloques(0x3ff << 12));
        t.stbc = cap & 0x700 != 0;
        t.ldpc = cap & 0x10 != 0;
        t.intervalo_corto = match ancho {
            3 => cap & 0x40 != 0,
            2 => cap & 0x20 != 0,
            1 => e.ht.is_some_and(|h| h[0] & 0x40 != 0),
            _ => sgi,
        };
    } else if let Some(h) = &e.ht {
        modos |= 1 << 2;
        for flujo in 0..4usize {
            mascara |= u64::from(h[3 + flujo]) << (12 * (flujo + 1));
        }
        altas = Some(bloques(0xff << 12));
        let cap = u16::from_le_bytes([h[0], h[1]]);
        t.ldpc = cap & 0x0001 != 0;
        t.stbc = cap & 0x0300 != 0;
        t.intervalo_corto = cap & if ancho == 0 { 0x0020 } else { 0x0040 } != 0;
    }
    // De las legadas, con HT o más solo quedan las obligatorias de abajo.
    if let Some(altas) = altas {
        let mut bajas = 0u64;
        if modos & 2 != 0 {
            bajas |= 0x10;
        }
        if modos & 1 != 0 {
            bajas |= 0x5;
        }
        let filtrada = mascara & (altas | bajas);
        if filtrada != 0 {
            mascara = filtrada;
        }
    } else if modos & 2 != 0 {
        mascara &= OFDM | 0x5;
    }
    t.modos = modos;
    t.mascara = mascara;
    t
}

/// Lee un par de umbrales de relleno: 16 µs solo, 8 µs o ninguno.
fn umbral(ppe: &[u8], bit: usize) -> u8 {
    let palabra = par(ppe, bit >> 3) >> (bit & 7);
    let (de_16, de_8) = (palabra & 7, (palabra >> 3) & 7);
    if de_16 != 7 && de_8 == 7 {
        2
    } else if de_8 != 7 {
        1
    } else {
        0
    }
}

/// El relleno que pide una estación EHT (además de los de HE, 3: 20 µs).
fn relleno_eht(he: &[u8], eht: &[u8], flujos: usize) -> [u8; 4] {
    // PHY: byte 5, bit 3 (hay umbrales) y bits 4 y 5 (relleno nominal).
    let nominal = eht.get(7).copied().unwrap_or(0);
    if nominal & 0x08 == 0 {
        return [(nominal >> 4) & 3; 4];
    }
    let Some(ppe) = eht.get(11 + largo_de_mapas_eht(he, eht)..).filter(|p| p.len() >= 2) else { return [0; 4] };
    // Cabecera de 4 bits de flujos y 5 de tamaños; luego, por flujo, dos
    // umbrales de 3 bits por cada tamaño.
    let unidades = (par(ppe, 0) >> 4) & 0x1f;
    let mut bit = 9 + unidades.count_ones() as usize * 6 * flujos;
    let mut relleno = [1u8; 4];
    for (i, r) in relleno.iter_mut().enumerate() {
        if unidades & 1 << i == 0 {
            continue;
        }
        *r = umbral(ppe, bit);
        bit += 6;
    }
    relleno
}

/// El relleno de paquete que pide una estación HE o EHT por ancho (0: nada,
/// 1: 8 µs, 2: 16 µs, 3: 20 µs).
pub fn relleno_de(e: &EnlaceEstacion, c: Cadenas) -> [u8; 4] {
    let Some(h) = e.he.as_deref().filter(|h| h.len() >= 21) else { return [0; 4] };
    let flujos = usize::from(e.flujos.max(1).min(c.tx.max(1)) - 1);
    if let Some(x) = e.eht.as_deref().filter(|x| x.len() >= 14) {
        return relleno_eht(h, x, flujos);
    }
    let byte = |i: usize| h.get(i).copied().unwrap_or(0);
    // PHY: byte 6 (bit 7, hay umbrales) y byte 9 (relleno nominal).
    if byte(6 + 6) & 0x80 == 0 {
        return [byte(6 + 9) >> 6; 4];
    }
    // Los umbrales van tras los mapas de MCS: 4 bytes, y 4 más por cada ancho
    // de 160 que admita.
    let donde = 21 + if byte(6) & 0x08 != 0 { 4 } else { 0 } + if byte(6) & 0x10 != 0 { 4 } else { 0 };
    let Some(ppe) = h.get(donde..).filter(|p| !p.is_empty()) else { return [0; 4] };
    let unidades = (ppe[0] >> 3) & 0x0f;
    // Cabecera de 7 bits y, por flujo, dos umbrales de 3 bits por cada tamaño.
    let mut bit = 7 + unidades.count_ones() as usize * 6 * flujos;
    let mut relleno = [1u8; 4];
    for (i, r) in relleno.iter_mut().enumerate() {
        if unidades & 1 << i == 0 {
            continue;
        }
        *r = umbral(ppe, bit);
        bit += 6;
    }
    relleno
}
