//! Los canales y los elementos de capacidades que anuncian los chips.

use alloc::vec::Vec;

use controlador::familias::wifi::{Banda, Canal, CanalChip, Region, limite, mhz_de};

use crate::bytes::Escritor;

/// Los números de canal de 20 MHz de cada banda.
pub fn numeros(banda: Banda) -> Vec<u8> {
    match banda {
        Banda::G2 => (1..=14).collect(),
        Banda::G5 => (36..=64).step_by(4).chain((100..=144).step_by(4)).chain((149..=177).step_by(4)).collect(),
        Banda::G6 => (1..=233).step_by(4).collect(),
    }
}

/// Los canales de la banda con la potencia tope dada (dBm). La regla del país la
/// pone el servicio; aquí solo lo que el chip no puede.
pub fn canales(banda: Banda, potencia: i8) -> Vec<CanalChip> {
    numeros(banda)
        .into_iter()
        .filter_map(|n| mhz_de(banda, n))
        .map(|mhz| CanalChip {
            mhz,
            potencia_max: potencia,
            limites: if mhz == 2484 { limite::SIN_40_ABAJO | limite::SIN_40_ARRIBA | limite::SIN_HE } else { 0 },
        })
        .collect()
}

/// El tope del país (dBm PIRE) de todo lo que ocupa el canal: el menor de sus
/// trozos de 20 MHz. Sin región puesta, 20; si el primario no está en ella, 0.
pub fn tope(region: Option<&Region>, canal: &Canal) -> i8 {
    let Some(r) = region else { return 20 };
    let Some(primario) = r.canales.iter().find(|c| c.mhz == canal.primario) else { return 0 };
    let (bajo, alto) = canal.bordes();
    let dentro = |m: u16| (m > bajo && m < alto) || (canal.centro2 != 0 && m.abs_diff(canal.centro2) < 40);
    r.canales.iter().filter(|c| dentro(c.mhz)).map(|c| c.potencia_max).fold(primario.potencia_max, i8::min)
}

/// El tope del país (dBm) de un número de canal de las tablas de potencia, que
/// además de los de 20 MHz lleva los centros de 40, 80, 160 y 320: el menor de
/// los canales que ese centro cubre.
pub fn tope_de_numero(region: Option<&Region>, banda: Banda, numero: u8) -> i8 {
    let Some(r) = region else { return 20 };
    // Cuántos números a cada lado abarca el centro.
    let medio: u8 = match banda {
        Banda::G2 => 0,
        Banda::G5 => {
            let desde = if numero < 100 { 36 } else if numero < 149 { 100 } else { 149 };
            let d = numero.saturating_sub(desde);
            if d % 8 == 2 { 2 } else if d % 16 == 6 { 6 } else if d % 32 == 14 { 14 } else { 0 }
        }
        Banda::G6 => match () {
            _ if numero % 8 == 3 => 2,
            _ if numero % 16 == 7 => 6,
            _ if numero % 32 == 15 => 14,
            _ if numero % 64 == 31 => 30,
            _ => 0,
        },
    };
    let desde = mhz_de(banda, numero.saturating_sub(medio).max(1));
    let hasta = mhz_de(banda, numero.saturating_add(medio));
    let (Some(desde), Some(hasta)) = (desde, hasta) else { return 0 };
    r.canales.iter().filter(|c| c.mhz >= desde && c.mhz <= hasta).map(|c| c.potencia_max).min().unwrap_or(0)
}

/// Lo que puede sacar cada cadena, en medios dBm, para que entre todas no pasen
/// de `tope`: 3 dB menos con dos, 4,5 con tres, 6 con cuatro, 7 con cinco.
pub fn por_cadena(tope: i8, cadenas: u8) -> i8 {
    let suman = [0i16, 6, 9, 12, 14][usize::from(cadenas.clamp(1, 5) - 1)];
    (i16::from(tope) * 2 - suman).clamp(-64, 63) as i8
}

/// El elemento `HT Capabilities` (802.11-2020, 9.4.2.55).
pub struct Ht {
    pub flujos: u8,
    pub ancho40: bool,
    pub ldpc: bool,
    pub stbc_tx: bool,
    /// A-MSDU de 7935 bytes.
    pub amsdu_larga: bool,
    /// El código de la densidad mínima de MPDU (0 a 7).
    pub densidad: u8,
}

impl Ht {
    pub fn armar(&self) -> [u8; 26] {
        // Ahorro de SM apagado, SGI en 20, RX STBC de un flujo.
        let mut cap: u16 = 0x000c | 0x0020 | 0x0100;
        if self.ancho40 {
            cap |= 0x0002 | 0x0040;
        }
        if self.ldpc {
            cap |= 0x0001;
        }
        if self.stbc_tx && self.flujos > 1 {
            cap |= 0x0080;
        }
        if self.amsdu_larga {
            cap |= 0x0800;
        }
        let mut e = [0u8; 26];
        e[0..2].copy_from_slice(&cap.to_le_bytes());
        // A-MPDU de hasta 64 KiB y la densidad.
        e[2] = 3 | (self.densidad & 7) << 2;
        for n in 0..usize::from(self.flujos.min(4)) {
            e[3 + n] = 0xff;
        }
        // «Tx MCS set defined».
        e[3 + 12] = 0x01;
        e
    }
}

/// El elemento `VHT Capabilities` (802.11-2020, 9.4.2.157).
pub struct Vht {
    pub flujos: u8,
    pub ancho160: bool,
    pub ldpc: bool,
    pub stbc_tx: bool,
    /// MPDU de hasta 11454 bytes.
    pub mpdu_larga: bool,
    pub beamformee: bool,
}

impl Vht {
    pub fn armar(&self) -> [u8; 12] {
        // SGI en 80, RX STBC de un flujo, A-MPDU de 2^(13+7)-1.
        let mut cap: u32 = 0x20 | 0x100 | 0x0380_0000 | 0x3000_0000;
        if self.mpdu_larga {
            cap |= 0x2;
        }
        if self.ancho160 {
            cap |= 0x4 | 0x40;
        }
        if self.ldpc {
            cap |= 0x10;
        }
        if self.stbc_tx && self.flujos > 1 {
            cap |= 0x80;
        }
        if self.beamformee {
            cap |= 0x1000 | 0x10_0000 | 3 << 13;
        }
        // MCS 0 a 9 en los flujos que hay, «no admitido» en los demás.
        let mapa = (0..8u16).fold(0u16, |m, n| m | (if n < u16::from(self.flujos) { 2 } else { 3 }) << (2 * n));
        let mut e = [0u8; 12];
        e[0..4].copy_from_slice(&cap.to_le_bytes());
        e[4..6].copy_from_slice(&mapa.to_le_bytes());
        e[8..10].copy_from_slice(&mapa.to_le_bytes());
        e
    }
}

/// El cuerpo de `EHT Capabilities`, sin conformado de haces ni umbrales PPE.
pub struct Eht {
    pub banda: Banda,
    pub flujos: u8,
    pub ancho160: bool,
    pub ancho320: bool,
}

impl Eht {
    pub fn armar(&self) -> Vec<u8> {
        let ancho160 = self.ancho160 && self.banda != Banda::G2;
        let ancho320 = self.ancho320 && self.banda == Banda::G6;
        // MAC: acceso prioritario de emergencia y control del modo de operación.
        let mac = [0x03, 0];
        let mut phy = [0u8; 9];
        // NDP con 4x EHT-LTF, y 320 MHz en 6 GHz.
        phy[0] = 0x08 | if ancho320 { 0x02 } else { 0 };
        // Relleno nominal de 16 us y EHT-LTF de más; hasta 5 EHT-LTF.
        phy[5] = 0x20 | 0x40;
        // MCS 15 en los anchos que se dan.
        let anchos: u8 = match (self.banda, ancho160, ancho320) {
            (_, _, true) => 0x0f,
            (_, true, false) => 0x07,
            (Banda::G2, ..) => 0x01,
            _ => 0x03,
        };
        phy[6] = 0x04 | anchos << 3;
        // Un byte por tramo de MCS (hasta 9, 11 y 13): flujos al recibir y al enviar.
        let n = self.flujos.clamp(1, 8);
        let tramos = [n | n << 4; 3];
        let mut e = Vec::with_capacity(20);
        e.extend_from_slice(&mac);
        e.extend_from_slice(&phy);
        e.extend_from_slice(&tramos);
        if ancho160 {
            e.extend_from_slice(&tramos);
        }
        if ancho320 {
            e.extend_from_slice(&tramos);
        }
        e
    }
}

/// El mapa de MCS 0 a 11 de HE para `flujos`.
pub fn mapa_he(flujos: u8) -> u16 {
    (0..8u16).fold(0u16, |m, n| m | (if n < u16::from(flujos) { 2 } else { 3 }) << (2 * n))
}

/// Los umbrales de PPE (802.11ax, 9.4.2.248.5): los de 8 y 16 µs para las RU
/// que el chip admite en cada banda.
pub fn ppe(flujos: u8, banda: Banda) -> Vec<u8> {
    const UMBRALES: [u8; 3] = [0x1c, 0xc7, 0x71];
    let ru: u8 = if banda == Banda::G2 { 0x3 } else { 0xf };
    let flujos = flujos.clamp(1, 8);
    let bits = 3 * usize::from(flujos) * ru.count_ones() as usize * 2;
    let bytes = bits.div_ceil(8);
    let mut v = Vec::with_capacity(bytes + 1);
    v.push((flujos - 1) | ru << 3);
    for i in 0..bytes.saturating_sub(1) {
        v.push(UMBRALES[i % 3]);
    }
    let resto = 8 - ((bits - 1) % 8) as u32;
    v.push(UMBRALES[bytes.saturating_sub(1) % 3] & (0xffu32 >> resto) as u8);
    v
}

/// El cuerpo de `HE Capabilities` de una estación Wi-Fi 6, con lo que la banda y
/// el chip permiten.
pub struct He {
    pub banda: Banda,
    pub flujos: u8,
    pub ancho160: bool,
}

impl He {
    pub fn armar(&self) -> Vec<u8> {
        self.armar_con_160(self.flujos)
    }

    /// Con otros flujos en 160 MHz que en 80.
    pub fn armar_con_160(&self, flujos160: u8) -> Vec<u8> {
        let mac: [u8; 6] = [0x01, 0x08, 0x00, 0x1a, 0x40, 0x00];
        let mut phy = [0u8; 11];
        phy[0] = if self.banda == Banda::G2 { 0x22 } else { 0x44 };
        phy[1] = 0x70;
        phy[2] = 0xce;
        phy[3] = 0x12;
        phy[4] = 0x0d;
        phy[5] = 0xc0;
        phy[6] = 0x33 | 0x80;
        phy[7] = 0x06;
        phy[8] = 0x42;
        phy[9] = 0x3f;
        let ancho160 = self.ancho160 && self.banda != Banda::G2;
        if ancho160 {
            phy[0] |= 0x08;
            phy[4] |= 0x60;
            phy[8] |= 0x0c;
        }
        let mapa = mapa_he(self.flujos);
        let mut e = Escritor::nuevo();
        e.bytes(&mac).bytes(&phy).le16(mapa).le16(mapa);
        if ancho160 {
            let mapa160 = mapa_he(flujos160);
            e.le16(mapa160).le16(mapa160);
        }
        e.bytes(&ppe(self.flujos, self.banda));
        e.fin()
    }
}

/// Los dos bytes de `HE 6 GHz Band Capabilities`: la densidad y los largos de
/// A-MPDU y MPDU que en 2,4 y 5 GHz van en HT y VHT.
pub fn he_6ghz() -> u16 {
    // Densidad 0 (sin límite), A-MPDU 2^(13+7), MPDU 11454, patrones de antena.
    7 << 3 | 2 << 6 | 3 << 9 | 0x3000
}
