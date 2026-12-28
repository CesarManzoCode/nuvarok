//! Lo que se anuncia y lo que queda al cruzarlo con lo del otro extremo.

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Canal, CapacidadesBanda, EnlaceEstacion, Mac, TASAS_LEGADAS};

use crate::elementos::{elemento, elemento_extendido, ext, id, poner_elemento, poner_extendido};
use crate::{u16le, u32le};

/// Bits de `HT Capabilities` y de `VHT Capabilities` que se miran.
const HT_40: u16 = 0x0002;
const HT_AHORRO: u16 = 0x000c;
/// Lo mismo en el elemento de 6 GHz.
const G6_AHORRO: u16 = 0x0600;
const HT_AMSDU_7935: u16 = 0x0800;
const HT_40_NO: u16 = 0x4000;
const HE_40_EN_2G: u8 = 0x02;
const HE_40_80: u8 = 0x04;
const HE_160: u8 = 0x08;
const HE_80_MAS_80: u8 = 0x10;
const EHT_320: u8 = 0x02;

/// El mapa de tasas (`TASAS_LEGADAS`) de los elementos y cuáles son obligatorias.
pub fn leer_tasas(elementos: &[u8]) -> (u16, u16) {
    let (mut todas, mut basicas) = (0, 0);
    for i in [id::TASAS, id::TASAS_MAS] {
        for b in elemento(elementos, i).unwrap_or(&[]) {
            // En unidades de 500 kbit/s, con el bit alto en las obligatorias. Los
            // números altos reservados (p. ej. 123, «solo H2E») no son tasas.
            let x = u16::from(b & 0x7f) * 5;
            if let Some(n) = TASAS_LEGADAS.iter().position(|t| *t == x) {
                todas |= 1 << n;
                if b & 0x80 != 0 {
                    basicas |= 1 << n;
                }
            }
        }
    }
    (todas, basicas)
}

/// Lo que obliga la red además de tasas: el número reservado de cada requisito.
pub fn exige(elementos: &[u8], numero: u8) -> bool {
    [id::TASAS, id::TASAS_MAS].iter().any(|i| elemento(elementos, *i).unwrap_or(&[]).contains(&(numero | 0x80)))
}

/// Solo se entra con SAE por resumen a elemento.
pub const SOLO_H2E: u8 = 123;

/// Los elementos de tasas de un mapa.
pub fn poner_tasas(salida: &mut Vec<u8>, tasas: u16, basicas: u16) {
    let lista: Vec<u8> = TASAS_LEGADAS
        .iter()
        .enumerate()
        .filter(|(n, _)| tasas >> n & 1 != 0)
        .map(|(n, t)| (t / 5) as u8 | if basicas >> n & 1 != 0 { 0x80 } else { 0 })
        .collect();
    let (primeras, resto) = lista.split_at(lista.len().min(8));
    poner_elemento(salida, id::TASAS, primeras);
    if !resto.is_empty() {
        poner_elemento(salida, id::TASAS_MAS, resto);
    }
}

/// Lo que se anuncia de HT, VHT, HE y EHT en un canal, a partir de lo del chip.
/// `punto`: lo anuncia un punto de acceso.
#[derive(Clone, Debug, Default)]
pub struct Propias {
    pub tasas: u16,
    pub ht: Option<[u8; 26]>,
    pub vht: Option<[u8; 12]>,
    pub he: Option<Vec<u8>>,
    pub he_6ghz: Option<u16>,
    pub eht: Option<Vec<u8>>,
}

impl Propias {
    /// `moderno`: con WEP o TKIP no se permiten HT ni lo que siguió.
    pub fn de(b: &CapacidadesBanda, canal: &Canal, moderno: bool) -> Propias {
        let mut p = Propias { tasas: b.tasas, ..Propias::default() };
        if !moderno || canal.ancho == Ancho::M20SinHt {
            return p;
        }
        if b.banda != Banda::G6 {
            p.ht = b.ht.map(|mut h| {
                let mut info = u16::from_le_bytes([h[0], h[1]]);
                if canal.ancho.mhz() < 40 {
                    // Sin 40 MHz no van su intervalo corto ni DSSS en 40.
                    info &= !(HT_40 | 0x0040 | 0x1000);
                }
                // Un cero no es «sin decir», es una sola antena despierta (E-375).
                if info & HT_AHORRO == 0 {
                    info |= HT_AHORRO;
                }
                [h[0], h[1]] = info.to_le_bytes();
                h
            });
        }
        if b.banda == Banda::G5 {
            p.vht = b.vht;
        }
        p.he = b.he.clone().filter(|h| h.len() >= 21);
        if b.banda == Banda::G6 {
            p.he_6ghz = b.he_6ghz.map(|x| if x & G6_AHORRO == 0 { x | G6_AHORRO } else { x });
        }
        if p.he.is_some() {
            p.eht = b.eht.clone().filter(|e| e.len() >= 14);
        }
        p
    }

    /// Los elementos, en el orden del estándar; EHT va al final de todo, aparte.
    pub fn poner(&self, salida: &mut Vec<u8>) {
        if let Some(h) = &self.ht {
            poner_elemento(salida, id::HT, h);
        }
        if let Some(v) = &self.vht {
            poner_elemento(salida, id::VHT, v);
        }
        if let Some(h) = &self.he {
            poner_extendido(salida, ext::HE, h);
        }
        if let Some(c) = self.he_6ghz {
            poner_extendido(salida, ext::HE_6GHZ, &c.to_le_bytes());
        }
        if let Some(e) = &self.eht {
            poner_extendido(salida, ext::EHT, e);
        }
    }

    /// Cuál es el canal más ancho en que se puede recibir.
    pub fn ancho(&self, banda: Banda) -> Ancho {
        ancho(banda, self.ht.as_ref(), self.vht.as_ref(), self.he.as_deref(), self.eht.as_deref())
    }
}

/// El ancho que admite quien anuncia estas capacidades.
fn ancho(banda: Banda, ht: Option<&[u8; 26]>, vht: Option<&[u8; 12]>, he: Option<&[u8]>, eht: Option<&[u8]>) -> Ancho {
    let de_ht = || match ht {
        Some(h) if u16::from_le_bytes([h[0], h[1]]) & HT_40 != 0 => Ancho::M40,
        Some(_) => Ancho::M20,
        None => Ancho::M20SinHt,
    };
    let fis = he.and_then(|h| h.get(6).copied());
    match banda {
        Banda::G2 => match (de_ht(), fis) {
            (Ancho::M40, _) => Ancho::M40,
            (_, Some(f)) if f & HE_40_EN_2G != 0 => Ancho::M40,
            (Ancho::M20SinHt, Some(_)) => Ancho::M20,
            (a, _) => a,
        },
        Banda::G5 | Banda::G6 => {
            if banda == Banda::G6 && eht.and_then(|e| e.get(2)).is_some_and(|f| f & EHT_320 != 0) {
                return Ancho::M320;
            }
            let por_he = fis.map(|f| match f {
                _ if f & HE_80_MAS_80 != 0 => Ancho::M80Mas80,
                _ if f & HE_160 != 0 => Ancho::M160,
                _ if f & HE_40_80 != 0 => Ancho::M80,
                _ => Ancho::M20,
            });
            let por_vht = vht.map(|v| match v[0] >> 2 & 3 {
                0 => Ancho::M80,
                1 => Ancho::M160,
                _ => Ancho::M80Mas80,
            });
            por_he.max(por_vht).unwrap_or(Ancho::M20SinHt).max(de_ht())
        }
    }
}

/// Lo que el otro anunció y queda al usarlo en `canal` con lo propio.
pub fn cruzar(elementos: &[u8], mac: Mac, enlace: u8, propias: &Propias, canal: &Canal) -> EnlaceEstacion {
    let (tasas, _) = leer_tasas(elementos);
    let ht = propias.ht.and_then(|_| elemento(elementos, id::HT)?.get(..26)?.try_into().ok());
    let vht = propias.vht.and_then(|_| elemento(elementos, id::VHT)?.get(..12)?.try_into().ok());
    let he = propias.he.as_ref().and_then(|_| elemento_extendido(elementos, ext::HE)).filter(|h| he_bien(h)).map(<[u8]>::to_vec);
    let he_6ghz = propias.he_6ghz.and_then(|_| u16le(elemento_extendido(elementos, ext::HE_6GHZ)?, 0));
    let eht = match (&he, &propias.eht) {
        (Some(_), Some(_)) => elemento_extendido(elementos, ext::EHT).filter(|e| e.len() >= 14).map(<[u8]>::to_vec),
        _ => None,
    };
    let suyo = ancho(canal.banda, ht.as_ref(), vht.as_ref(), he.as_deref(), eht.as_deref());
    let mio = propias.ancho(canal.banda);
    let mut e = EnlaceEstacion {
        enlace,
        mac,
        ancho: suyo.min(mio).min(canal.ancho),
        flujos: 1,
        tasas: tasas & propias.tasas,
        ht,
        vht,
        he,
        he_6ghz,
        eht,
    };
    // El modo de operación manda sobre lo anunciado: ancho y flujos de ahora.
    let modo = elemento(elementos, id::MODO_OPERACION).and_then(|m| m.first().copied());
    e.flujos = flujos(&e).min(flujos_propios(propias));
    if let Some(m) = modo {
        aplicar_modo(&mut e, m);
    }
    e
}

/// Aplica el campo de modo de operación (en el elemento o en su trama de acción).
pub fn aplicar_modo(e: &mut EnlaceEstacion, modo: u8) {
    // Con el bit alto, los flujos son otra cosa (haz dirigido).
    if modo & 0x80 != 0 {
        return;
    }
    let ancho = match (modo & 3, modo & 4 != 0) {
        (0, _) => Ancho::M20,
        (1, _) => Ancho::M40,
        (2, false) => Ancho::M80,
        _ => Ancho::M160,
    };
    if e.ancho != Ancho::M20SinHt {
        e.ancho = e.ancho.min(ancho);
    }
    e.flujos = e.flujos.min((modo >> 4 & 7) + 1);
}

fn he_bien(h: &[u8]) -> bool {
    let Some(f) = h.get(6) else { return false };
    let mcs = 4 + if f & HE_160 != 0 { 4 } else { 0 } + if f & HE_80_MAS_80 != 0 { 4 } else { 0 };
    h.len() >= 17 + mcs
}

/// Flujos de un mapa de dos bits por flujo (3: no admitido).
fn flujos_mapa(mapa: u16) -> u8 {
    (0..8u8).rev().find(|n| mapa >> (2 * n) & 3 != 3).map_or(0, |n| n + 1)
}

/// El MCS más alto por flujos en ese mapa: `None` si no los admite.
fn tope_mapa(mapa: u16, flujos: u8, por_valor: [u8; 3]) -> Option<u8> {
    por_valor.get(usize::from(mapa >> (2 * u32::from(flujos.checked_sub(1)?.min(7))) & 3)).copied()
}

fn flujos_de(ht: Option<&[u8; 26]>, vht: Option<&[u8; 12]>, he: Option<&[u8]>) -> u8 {
    let de_ht = ht.map_or(0, |h| h[3..7].iter().rposition(|m| *m != 0).map_or(0, |n| n as u8 + 1));
    let de_vht = vht.map_or(0, |v| flujos_mapa(u16::from_le_bytes([v[4], v[5]])));
    let de_he = he.and_then(|h| u16le(h, 17)).map_or(0, flujos_mapa);
    de_ht.max(de_vht).max(de_he).max(1)
}

/// Los que recibe.
fn flujos(e: &EnlaceEstacion) -> u8 {
    flujos_de(e.ht.as_ref(), e.vht.as_ref(), e.he.as_deref())
}

fn flujos_propios(p: &Propias) -> u8 {
    flujos_de(p.ht.as_ref(), p.vht.as_ref(), p.he.as_deref())
}

/// El MCS más alto que recibe con esos flujos, por norma. Lo que no admite, `None`.
pub struct Topes<'a>(pub &'a EnlaceEstacion);

impl Topes<'_> {
    /// El mapa de MCS de HT de esos flujos (8 bits).
    pub fn ht(&self, flujos: u8) -> u8 {
        let Some(h) = &self.0.ht else { return 0 };
        h[3..7].get(usize::from(flujos.wrapping_sub(1))).copied().unwrap_or(0)
    }

    pub fn vht(&self, flujos: u8) -> Option<u8> {
        let v = self.0.vht.as_ref()?;
        let m = tope_mapa(u16::from_le_bytes([v[4], v[5]]), flujos, [7, 8, 9])?;
        // El 9 de 20 MHz solo existe con tres y seis flujos.
        Some(if m == 9 && self.0.ancho.mhz() == 20 && flujos % 3 != 0 { 8 } else { m })
    }

    pub fn he(&self, flujos: u8) -> Option<u8> {
        let h = self.0.he.as_ref()?;
        // Hay un mapa para 80 MHz o menos, otro para 160 y otro para 80+80.
        let en = match self.0.ancho {
            Ancho::M160 | Ancho::M320 => 21,
            Ancho::M80Mas80 if h.get(6).is_some_and(|f| f & HE_160 != 0) => 25,
            Ancho::M80Mas80 => 21,
            _ => 17,
        };
        tope_mapa(u16le(h, en)?, flujos, [7, 9, 11])
    }

    pub fn eht(&self, flujos: u8) -> Option<u8> {
        let (e, h) = (self.0.eht.as_ref()?, self.0.he.as_ref()?);
        let mcs = e.get(11..)?;
        let f = *h.get(6)?;
        let caben = |b: u8| b & 0xf >= flujos;
        if f & (HE_40_EN_2G | HE_40_80 | HE_160) == 0 && mcs.len() >= 4 {
            // Solo de 20 MHz: hasta 7, 9, 11 y 13.
            return [13, 11, 9, 7].into_iter().zip([3, 2, 1, 0]).find(|(_, n)| caben(mcs[*n])).map(|x| x.0);
        }
        // Tres bytes por cada ancho: hasta 9, 11 y 13.
        let en = match self.0.ancho {
            Ancho::M320 => 3 * usize::from(f & HE_40_80 != 0) + 3 * usize::from(f & HE_160 != 0),
            Ancho::M160 | Ancho::M80Mas80 => 3 * usize::from(f & HE_40_80 != 0),
            _ => 0,
        };
        let m = mcs.get(en..en + 3)?;
        [13, 11, 9].into_iter().zip([2, 1, 0]).find(|(_, n)| caben(m[*n])).map(|x| x.0)
    }

    /// Recibe con intervalo de guarda corto en ese ancho (HT y VHT).
    pub fn corto(&self, ancho: Ancho) -> bool {
        let ht = |bit: u16| self.0.ht.is_some_and(|h| u16::from_le_bytes([h[0], h[1]]) & bit != 0);
        let vht = |bit: u32| self.0.vht.is_some_and(|v| u32le(&v, 0).unwrap_or(0) & bit != 0);
        match ancho {
            Ancho::M20 => ht(0x20),
            Ancho::M40 => ht(0x40),
            Ancho::M80 => vht(0x20),
            Ancho::M160 | Ancho::M80Mas80 => vht(0x40),
            _ => false,
        }
    }

    /// El A-MSDU más largo que recibe.
    pub fn amsdu(&self) -> usize {
        // Con VHT, HE y EHT lo limita el MPDU; se descuentan las cabeceras y el cifrado.
        let de_mpdu = |n: u8| match n {
            0 => 3839,
            1 => 7935,
            _ => 11398,
        };
        if let Some(e) = &self.0.eht {
            if let Some(b) = e.first().filter(|_| self.0.he_6ghz.is_none() && self.0.vht.is_none()) {
                return de_mpdu(b >> 6);
            }
        }
        if let Some(c) = self.0.he_6ghz {
            return de_mpdu((c >> 6 & 3) as u8);
        }
        if let Some(v) = &self.0.vht {
            return de_mpdu(v[0] & 3);
        }
        match &self.0.ht {
            Some(h) if u16::from_le_bytes([h[0], h[1]]) & HT_AMSDU_7935 != 0 => 7935,
            Some(_) => 3839,
            None => 0,
        }
    }

    /// Duerme antenas (SM PS estático): solo un flujo.
    pub fn una_antena(&self) -> bool {
        self.0.ht.is_some_and(|h| u16::from_le_bytes([h[0], h[1]]) & HT_AHORRO == 0)
    }
}

/// La red no tolera 40 MHz en 2.4 GHz.
pub fn no_tolera_40(elementos: &[u8]) -> bool {
    elemento(elementos, id::HT).and_then(|h| u16le(h, 0)).is_some_and(|i| i & HT_40_NO != 0)
        || elemento(elementos, 72).and_then(|b| b.first()).is_some_and(|b| b & 0x06 != 0)
}
