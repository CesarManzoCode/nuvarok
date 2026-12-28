//! Lo que el chip anuncia de sí mismo y lo que se lee de lo que anuncian las
//! demás estaciones, en los bytes de los elementos `HT`, `VHT` y `HE`.
//!
//! No se anuncia la formación de haces: el MAC no está preparado para sondear
//! el canal.

use alloc::vec::Vec;

use controlador::familias::wifi::{
    Ancho, Banda, CanalChip, Capacidades, CapacidadesBanda, Cifrado, Combinacion, EnlaceEstacion, Reparto, descarga,
    mhz_de, sabe,
};

use crate::red::Tasas;

/// Las estaciones que se llevan a la vez como punto de acceso.
pub const ESTACIONES: u8 = 32;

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

fn vht(c: Cadenas) -> [u8; 12] {
    let mut v = [0u8; 12];
    // MPDU de 11454, LDPC, intervalo corto en 80, STBC, HTC y A-MPDU de 1 MB.
    let mut cap: u32 = 0x2 | 0x10 | 0x20 | 0x100 | 0x0040_0000 | 0x0380_0000;
    if c.tx > 1 {
        cap |= 0x80;
    }
    v[..4].copy_from_slice(&cap.to_le_bytes());
    // MCS 0 a 9 en 80 MHz.
    v[4..6].copy_from_slice(&mapa_mcs(c.rx, 2).to_le_bytes());
    v[6..8].copy_from_slice(&(433 * u16::from(c.rx)).to_le_bytes());
    v[8..10].copy_from_slice(&mapa_mcs(c.tx, 2).to_le_bytes());
    v[10..12].copy_from_slice(&(433 * u16::from(c.tx)).to_le_bytes());
    v
}

fn he(c: Cadenas, banda: Banda) -> Vec<u8> {
    // MAC: HTC, relleno de 16 µs en las tramas de disparo, acuse de todo, BSR,
    // A-MPDU mayor, A-MSDU dentro de A-MPDU y disparo en HT y VHT.
    let mac = [0x01u8, 0x08, 0x02 | 0x08, 0x10, 0x40, 0x80];
    let ancho = if banda == Banda::G2 { 0x02 } else { 0x04 };
    let dos = if c.tx > 1 { 0x04 } else { 0 };
    let phy = [
        ancho,
        // Clase A, LDPC y HE-LTF con 0,8 µs.
        0x10 | 0x20 | 0x40,
        // NDP 4x con 3,2 µs y STBC.
        0x02 | 0x04 | 0x08,
        // DCM de hasta 16-QAM en los dos sentidos.
        0x18 | 0x03 | dos,
        0x00,
        0x00,
        0x00,
        // Factor de potencia y 4xLTF con 0,8 µs.
        0x02 | 0x04 | 0x08,
        // ER SU con 4x y 1x, y DCM hasta 996 tonos.
        0x01 | 0x10 | 0x80,
        // HE-SIG-B largo, 1024-QAM en unidades chicas, MU a todo el ancho y
        // relleno nominal de 16 µs.
        0x01 | 0x04 | 0x08 | 0x10 | 0x20 | 2 << 6,
        0x00,
    ];
    let mut v = Vec::with_capacity(21);
    v.extend_from_slice(&mac);
    v.extend_from_slice(&phy);
    // MCS 0 a 11.
    v.extend_from_slice(&mapa_mcs(c.rx, 2).to_le_bytes());
    v.extend_from_slice(&mapa_mcs(c.tx, 2).to_le_bytes());
    v
}

/// El elemento `HE 6 GHz Band Capabilities`: sin separación mínima entre MPDU,
/// A-MPDU de 1 MB, MPDU de 11454, sin ahorro por flujos y con el mismo
/// diagrama de antena al enviar y al recibir.
const HE_6GHZ: u16 = 7 << 3 | 2 << 6 | 3 << 9 | 0x1000 | 0x2000;

fn banda(banda: Banda, c: Cadenas) -> CapacidadesBanda {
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
        vht: g5.then(|| vht(c)),
        he: Some(he(c, banda)),
        he_6ghz: seis.then_some(HE_6GHZ),
        eht: None,
    }
}

/// Las de los chips que llegan a enviar: estación o punto de acceso. `seis`
/// dice si el chip tiene la banda de 6 GHz.
pub fn de_radio(c: Cadenas, seis: bool) -> Capacidades {
    let mut bandas = alloc::vec![banda(Banda::G2, c), banda(Banda::G5, c)];
    if seis {
        bandas.push(banda(Banda::G6, c));
    }
    let antenas = |n: u8| if n >= 2 { 3 } else { 2 };
    Capacidades {
        reparto: Reparto::Equipo,
        descarga: descarga::TASA | descarga::AHORRO | descarga::BALIZA,
        sabe: sabe::PUNTO_ACCESO | sabe::MONITOR | sabe::INYECTAR,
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

/// Las tasas entre las que el firmware puede elegir para una estación.
pub fn tasas_para(e: &EnlaceEstacion, macid: u8, banda: Banda, c: Cadenas, ancho_del_canal: u8) -> Tasas {
    const CCK: u64 = 0x00f;
    const OFDM: u64 = 0xff0;
    let ancho = match e.ancho {
        Ancho::M40 => 1u8,
        Ancho::M80 | Ancho::M80Mas80 | Ancho::M160 | Ancho::M320 => 2,
        _ => 0,
    }
    .min(ancho_del_canal);
    let mut t = Tasas {
        macid,
        ancho,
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
        modos |= 1 << 4;
        t.he = true;
        mascara |= mascara_mcs(par(h, 17), 11, 2);
        altas = Some(bloques(0xfff << 12));
        let phy = |i: usize| h.get(6 + i).copied().unwrap_or(0);
        t.ldpc = phy(1) & 0x20 != 0;
        t.stbc = phy(2) & 0x08 != 0;
        t.dcm = phy(3) & 0x18 != 0;
    } else if let Some(v) = &e.vht {
        modos |= 1 << 3;
        let cap = u32::from_le_bytes([v[0], v[1], v[2], v[3]]);
        let (mayor, sgi) = if ancho == 0 { (8, e.ht.is_some_and(|h| h[0] & 0x20 != 0)) } else { (9, false) };
        mascara |= mascara_mcs(par(v, 4), mayor, 1);
        altas = Some(bloques(0x3ff << 12));
        t.stbc = cap & 0x700 != 0;
        t.ldpc = cap & 0x10 != 0;
        t.intervalo_corto = match ancho {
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

/// El relleno de paquete que pide una estación HE por ancho (0: nada, 1: 8 µs,
/// 2: 16 µs).
pub fn relleno_de(e: &EnlaceEstacion, c: Cadenas) -> [u8; 4] {
    let Some(h) = e.he.as_deref().filter(|h| h.len() >= 21) else { return [0; 4] };
    let byte = |i: usize| h.get(i).copied().unwrap_or(0);
    // PHY: byte 6 (bit 7, hay umbrales) y byte 9 (relleno nominal).
    if byte(6 + 6) & 0x80 == 0 {
        return [byte(6 + 9) >> 6; 4];
    }
    // Los umbrales van tras los mapas de MCS: 4 bytes, y 4 más por cada ancho
    // de 160 que admita.
    let donde = 21 + if byte(6) & 0x08 != 0 { 4 } else { 0 } + if byte(6) & 0x10 != 0 { 4 } else { 0 };
    let Some(ppe) = h.get(donde..).filter(|p| !p.is_empty()) else { return [0; 4] };
    let flujos = usize::from(e.flujos.max(1).min(c.tx.max(1)) - 1);
    let unidades = (ppe[0] >> 3) & 0x0f;
    // Cabecera de 7 bits y, por flujo, dos umbrales de 3 bits por cada tamaño.
    let mut bit = 7 + unidades.count_ones() as usize * 6 * flujos;
    let mut relleno = [1u8; 4];
    for (i, r) in relleno.iter_mut().enumerate() {
        if unidades & 1 << i == 0 {
            continue;
        }
        let palabra = par(ppe, bit >> 3) >> (bit & 7);
        bit += 6;
        let (de_16, de_8) = (palabra & 7, (palabra >> 3) & 7);
        *r = if de_16 != 7 && de_8 == 7 {
            2
        } else if de_8 != 7 {
            1
        } else {
            0
        };
    }
    relleno
}
