//! Lo que el chip dice que sabe: canales y anchos de cada banda y los elementos
//! HT, VHT y HE que le corresponden.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::wifi::{Banda, CanalChip, CapacidadesBanda, limite};
use controlador::Fallo;

use crate::wl::{self, Codigo};

/// Bits de `bw_cap`.
const DE_40: u32 = 1 << 1;
const DE_80: u32 = 1 << 2;
const DE_160: u32 = 1 << 3;
/// Los números de banda de `bw_cap`.
const BANDA_5: u32 = 1;
const BANDA_2: u32 = 2;
const BANDA_6: u32 = 4;
/// Marcas de `per_chan_info`.
const CANAL_CON_RADAR: u32 = 1 << 3;
const CANAL_PASIVO: u32 = 1 << 5;
/// Las órdenes del parámetro `he`.
const HE_ACTIVO: u16 = 0;
const HE_DE_FABRICA: u16 = 18;
/// Versión, largo, tipo y subtipo, MAC (6) y PHY (11).
const LARGO_DE_FABRICA: u16 = 23;

/// Cómo se le preguntan las cosas al firmware; lo pone quien tiene el bus.
pub trait Preguntas {
    fn variable(&mut self, nombre: &str, entrada: &[u8], largo: usize) -> Result<Vec<u8>, Fallo>;

    fn numero(&mut self, nombre: &str) -> Option<u32> {
        wl::le32(&self.variable(nombre, &[], 4).ok()?, 0)
    }
}

/// Las antenas y los flujos que tiene.
struct Flujos {
    antenas_rx: u32,
    antenas_tx: u32,
    rx: u32,
    tx: u32,
}

/// Lo medido: las bandas y las antenas de envío y de recepción.
pub struct Medido {
    pub bandas: Vec<CapacidadesBanda>,
    pub antenas_tx: u8,
    pub antenas_rx: u8,
}

/// El ancho de banda que admite cada banda (`bw_cap`, en el orden 2,4, 5 y 6).
fn anchos(p: &mut dyn Preguntas) -> [u32; 3] {
    let mut de = |banda: u32| p.variable("bw_cap", &banda.to_le_bytes(), 4).ok().and_then(|r| wl::le32(&r, 0));
    if let (Some(dos), Some(cinco)) = (de(BANDA_2), de(BANDA_5)) {
        return [dos, cinco, de(BANDA_6).unwrap_or(0)];
    }
    // Los firmware anteriores: 0 solo 20, 1 también 40, 2 40 solo en 5 GHz.
    match p.numero("mimo_bw_cap") {
        Some(1) => [1 | DE_40, 1 | DE_40, 0],
        Some(2) => [1, 1 | DE_40, 0],
        _ => [1, 1, 0],
    }
}

fn indice(banda: Banda) -> usize {
    match banda {
        Banda::G2 => 0,
        Banda::G5 => 1,
        Banda::G6 => 2,
    }
}

/// Los canales de `chanspecs`, con lo que no se puede en cada uno.
fn canales(p: &mut dyn Preguntas, codigo: Codigo, anchos: &[u32; 3]) -> Result<Vec<CapacidadesBanda>, Fallo> {
    let lista = p.variable("chanspecs", &[], 2048)?;
    let cuantos = wl::le32(&lista, 0).unwrap_or(0).min(511) as usize;
    let codigos: Vec<u16> = (0..cuantos).filter_map(|i| wl::le32(&lista, 4 + 4 * i).map(|c| c as u16)).collect();
    let mut bandas: Vec<CapacidadesBanda> = Vec::new();
    // Primero los de 20 MHz, que dan la lista; después los anchos la abren.
    for &c in &codigos {
        let Some(mhz) = wl::mhz_de_chanspec(codigo, c) else { continue };
        if wl::ancho_de_chanspec(codigo, c) != Some(20) {
            continue;
        }
        let Some(banda) = Banda::de_mhz(mhz) else { continue };
        let i = match bandas.iter().position(|b| b.banda == banda) {
            Some(i) => i,
            None => {
                let tasas = if banda == Banda::G2 { 0xFFF } else { 0xFF0 };
                bandas.push(CapacidadesBanda { banda, tasas, ..CapacidadesBanda::default() });
                bandas.len() - 1
            }
        };
        let Some(b) = bandas.get_mut(i) else { continue };
        if b.canales.iter().any(|x| x.mhz == mhz) {
            continue;
        }
        let mut limites = limite::SIN_40_ARRIBA | limite::SIN_40_ABAJO | limite::SIN_80 | limite::SIN_160;
        if let Some(info) = p.variable("per_chan_info", &u32::from(c).to_le_bytes(), 4).ok().and_then(|r| wl::le32(&r, 0)) {
            if info & CANAL_CON_RADAR != 0 {
                limites |= limite::RADAR | limite::SOLO_ESCUCHAR;
            }
            if info & CANAL_PASIVO != 0 {
                limites |= limite::SOLO_ESCUCHAR;
            }
        }
        b.canales.push(CanalChip { mhz, potencia_max: 20, limites });
    }
    for &c in &codigos {
        let (Some(mhz), Some(ancho)) = (wl::mhz_de_chanspec(codigo, c), wl::ancho_de_chanspec(codigo, c)) else {
            continue;
        };
        let Some(banda) = Banda::de_mhz(mhz) else { continue };
        let admite = anchos.get(indice(banda)).copied().unwrap_or(0);
        let abre = match ancho {
            40 if admite & DE_40 != 0 => {
                // El centro va por encima del primario si el otro canal está arriba.
                let centro = wl::numero_de_centro(c);
                let primario = controlador::familias::wifi::numero_de(mhz).map_or(0, u16::from);
                if centro > primario { limite::SIN_40_ARRIBA } else { limite::SIN_40_ABAJO }
            }
            80 if admite & DE_80 != 0 => limite::SIN_80,
            160 if admite & DE_160 != 0 => limite::SIN_160,
            _ => continue,
        };
        if let Some(b) = bandas.iter_mut().find(|b| b.banda == banda)
            && let Some(canal) = b.canales.iter_mut().find(|x| x.mhz == mhz)
        {
            canal.limites &= !abre;
        }
    }
    if bandas.is_empty() {
        return Err(Fallo::protocolo(format!("el firmware no dio ningún canal ({cuantos} códigos)")));
    }
    bandas.sort_by_key(|b| b.banda);
    for b in &mut bandas {
        b.canales.sort_by_key(|c| c.mhz);
    }
    Ok(bandas)
}

/// El elemento `HT Capabilities`.
fn ht(ancho: u32, f: &Flujos) -> [u8; 26] {
    // SM Power Save apagado, intervalo corto a 20 y DSSS/CCK a 40.
    let mut info: u16 = 3 << 2 | 1 << 5 | 1 << 12;
    if ancho & DE_40 != 0 {
        info |= 1 << 1 | 1 << 6;
    }
    let mut e = [0u8; 26];
    e[..2].copy_from_slice(&info.to_le_bytes());
    // A-MPDU de hasta 64 KiB, separados 16 µs.
    e[2] = 3 | 7 << 2;
    for b in e[3..13].iter_mut().take(f.antenas_rx.clamp(1, 4) as usize) {
        *b = 0xFF;
    }
    // El juego de MCS de envío está definido.
    e[15] = 1;
    e
}

/// Un mapa de MCS por flujo: `vale` en los primeros `flujos`, "no" en los demás.
fn mapa(flujos: u32, vale: u16) -> u16 {
    (0..flujos.clamp(1, 8)).fold(0xFFFF, |m, _| m << 2 | vale)
}

/// Lo que dicen del `VHT Capabilities` los parámetros del chip.
struct DeVht {
    ldpc: bool,
    stbc_rx: u32,
    stbc_tx: bool,
    recibe_haces: u32,
    forma_haces: u32,
}

fn vht(ancho: u32, f: &Flujos, d: &DeVht) -> [u8; 12] {
    // Intervalo corto a 80, patrones de antena fijos y A-MPDU de 1 MiB.
    let mut info: u32 = 1 << 5 | 1 << 28 | 1 << 29 | 7 << 23;
    if d.ldpc {
        info |= 1 << 4;
    }
    if d.stbc_tx {
        info |= 1 << 7;
    }
    info |= (d.stbc_rx & 7) << 8;
    if ancho & DE_160 != 0 {
        info |= 1 << 2 | 1 << 6;
    }
    // Formar y recibir haces, de uno y de varios usuarios.
    if d.forma_haces & 1 != 0 {
        info |= 1 << 11;
    }
    if d.recibe_haces & 1 != 0 {
        info |= 1 << 12;
    }
    if d.forma_haces & 2 != 0 {
        info |= 1 << 19;
    }
    if d.recibe_haces & 2 != 0 {
        info |= 1 << 20;
    }
    if (d.forma_haces != 0 || d.recibe_haces != 0) && f.tx > 1 {
        info |= 2 << 13 | (f.tx - 1).min(7) << 16 | 3 << 26;
    }
    let mut e = [0u8; 12];
    e[..4].copy_from_slice(&info.to_le_bytes());
    // Hasta MCS 9 (256-QAM).
    e[4..6].copy_from_slice(&mapa(f.rx, 2).to_le_bytes());
    e[6..8].copy_from_slice(&((433 * f.rx.clamp(1, 8)) as u16).to_le_bytes());
    e[8..10].copy_from_slice(&mapa(f.tx, 2).to_le_bytes());
    e[10..12].copy_from_slice(&((433 * f.tx.clamp(1, 8)) as u16).to_le_bytes());
    e
}

/// Los bits de MAC y PHY con que el firmware dice que trae 802.11ax.
fn he_de_fabrica(p: &mut dyn Preguntas) -> Option<([u8; 6], [u8; 11])> {
    let mut pide = wl::xtlv(HE_ACTIVO, 1);
    if p.variable("he", &pide, 8).ok()?.first().copied().unwrap_or(0) == 0 {
        return None;
    }
    pide = wl::xtlv(HE_DE_FABRICA, LARGO_DE_FABRICA);
    let r = p.variable("he", &pide, 32).ok()?;
    let mac: [u8; 6] = r.get(6..12)?.try_into().ok()?;
    let phy: [u8; 11] = r.get(12..23)?.try_into().ok()?;
    Some((mac, phy))
}

/// El cuerpo del `HE Capabilities`: MAC, PHY y los mapas de MCS.
fn he(mac: &[u8; 6], phy: &[u8; 11], f: &Flujos) -> Vec<u8> {
    let mut e = Vec::with_capacity(25);
    e.extend_from_slice(mac);
    let mut phy = *phy;
    // Los umbrales de PPE no los da el firmware: no se anuncian.
    phy[6] &= !0x80;
    e.extend_from_slice(&phy);
    // Hasta MCS 11 (1024-QAM): 80 MHz y, si el PHY los tiene, 160 y 80+80.
    let (rx, tx) = (mapa(f.rx, 2).to_le_bytes(), mapa(f.tx, 2).to_le_bytes());
    let juegos = 1 + usize::from(phy[0] & 0x08 != 0) + usize::from(phy[0] & 0x10 != 0);
    for _ in 0..juegos {
        e.extend_from_slice(&rx);
        e.extend_from_slice(&tx);
    }
    e
}

/// `HE 6 GHz Band Capabilities`: separación de 8 µs, A-MPDU de 1 MiB y MPDU de
/// 11454 bytes.
const HE_6GHZ: u16 = 6 | 7 << 3 | 2 << 6;

/// Todo lo de las bandas.
pub fn medir(p: &mut dyn Preguntas, codigo: Codigo) -> Result<Medido, Fallo> {
    let anchos = anchos(p);
    let mut bandas = canales(p, codigo, &anchos)?;
    let antenas = |mascara: Option<u32>| mascara.filter(|&m| m != 0).map_or(1, |m| m.count_ones());
    let antenas_rx = antenas(p.numero("rxchain"));
    let antenas_tx = antenas(p.numero("txchain"));
    let flujos = Flujos {
        antenas_rx,
        antenas_tx,
        rx: p.numero("rxstreams").filter(|&n| n != 0).unwrap_or(antenas_rx),
        tx: p.numero("txstreams").filter(|&n| n != 0).unwrap_or(antenas_tx),
    };
    let con_ht = p.numero("nmode").is_some_and(|n| n != 0);
    let con_vht = p.numero("vhtmode").is_some_and(|n| n != 0);
    let de_vht = DeVht {
        ldpc: p.numero("ldpc_cap").is_some_and(|n| n != 0),
        stbc_rx: p.numero("stbc_rx").unwrap_or(0),
        stbc_tx: p.numero("stbc_tx").is_some_and(|n| n != 0),
        recibe_haces: if con_vht { p.numero("txbf_bfe_cap").unwrap_or(0) } else { 0 },
        forma_haces: if con_vht { p.numero("txbf_bfr_cap").unwrap_or(0) } else { 0 },
    };
    let fabrica = he_de_fabrica(p);
    for b in &mut bandas {
        let ancho = anchos.get(indice(b.banda)).copied().unwrap_or(0);
        if con_ht && b.banda != Banda::G6 {
            b.ht = Some(ht(ancho, &flujos));
        }
        if con_vht && b.banda == Banda::G5 {
            b.vht = Some(vht(ancho, &flujos, &de_vht));
        }
        if let Some((mac, phy)) = &fabrica {
            b.he = Some(he(mac, phy, &flujos));
            if b.banda == Banda::G6 {
                b.he_6ghz = Some(HE_6GHZ);
            }
        }
    }
    Ok(Medido {
        bandas,
        antenas_tx: flujos.antenas_tx.min(8) as u8,
        antenas_rx: flujos.antenas_rx.min(8) as u8,
    })
}
