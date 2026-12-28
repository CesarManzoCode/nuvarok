//! Lo que el firmware necesita saber de otra estación para elegirle la tasa
//! (`TLC_MNG_CONFIG`): el modo, los MCS de cada ancho que entienden los dos, los
//! intervalos de guarda y el relleno final que pide.

use controlador::Fallo;
use controlador::familias::wifi::{Banda, CapacidadesBanda, EnlaceEstacion, EstadoEstacion, Modo};
use intel_wifi::tasas::del_chip;
use intel_wifi::{Arma, Paq, en8, en16, en32};

use crate::chip::Chip;
use crate::enlaces::ancho_fw;

const NO_HT: u8 = 0;
const HT: u8 = 1;
const VHT: u8 = 2;
const HE: u8 = 3;
const EHT: u8 = 4;

mod marca {
    pub const STBC: u16 = 1;
    pub const LDPC: u16 = 2;
    pub const DCM: u16 = 8;
    pub const LTF_EXTRA: u16 = 0x40;
}

/// El campo de anchos del primer byte PHY de HE.
const ANCHOS_HE: u8 = 0x1e;
const HE_160: u8 = 0x08;

/// Los MCS por flujo y ancho (hasta 80, 160 y 320 MHz).
type Mcs = [[u32; 3]; 2];

pub fn ht_info(l: &EnlaceEstacion) -> u16 {
    l.ht.map_or(0, |h| en16(&h, 0))
}

pub fn vht_info(l: &EnlaceEstacion) -> u32 {
    l.vht.map_or(0, |v| en32(&v, 0))
}

/// Ahorro por antenas: 0 usa una sola, 1 pide aviso, 3 no ahorra.
pub fn smps(l: &EnlaceEstacion) -> u8 {
    match (l.he_6ghz, l.ht) {
        (Some(c), _) => (c >> 9 & 3) as u8,
        (None, Some(h)) => (en16(&h, 0) >> 2 & 3) as u8,
        _ => 3,
    }
}

/// Los flujos que se le pueden mandar.
pub fn flujos(l: &EnlaceEstacion) -> u8 {
    if smps(l) == 0 { 1 } else { l.flujos.max(1) }
}

fn mcs_vht(l: &EnlaceEstacion, ancho: u16) -> Mcs {
    let mut m = Mcs::default();
    let mapa = l.vht.map_or(0xffff, |v| en16(&v, 4));
    for (n, fila) in m.iter_mut().enumerate().take(usize::from(flujos(l))) {
        let tope = match mapa >> (2 * n) & 3 {
            3 => continue,
            t => 7 + t,
        };
        let mut bits = (1u32 << (tope + 1)) - 1;
        if ancho == 20 {
            bits &= !(1 << 9);
        }
        fila[0] = bits;
        if ancho >= 160 {
            fila[1] = bits;
        }
    }
    m
}

fn mcs_he(suya: &[u8], propia: &[u8], flujos: u8) -> Mcs {
    let mut m = Mcs::default();
    let de = |c: &[u8], hay: bool, en: usize| if hay && c.len() >= en + 2 { en16(c, en) } else { 0xffff };
    let ancho = |c: &[u8]| en8(c, 6) & HE_160 != 0;
    // De la suya, lo que recibe; de lo propio, lo que se transmite.
    let mapas = [(de(suya, true, 17), de(propia, true, 19)), (de(suya, ancho(suya), 21), de(propia, ancho(propia), 23))];
    for (b, (rx, tx)) in mapas.into_iter().enumerate() {
        for (n, fila) in m.iter_mut().enumerate().take(usize::from(flujos)) {
            fila[b] = match (rx >> (2 * n) & 3, tx >> (2 * n) & 3) {
                (3, _) | (_, 3) => 0,
                (r, t) => [0xff, 0x3ff, 0xfff][usize::from(r.min(t))],
            };
        }
    }
    m
}

fn mcs_eht(l: &EnlaceEstacion, propia: &CapacidadesBanda, somos_punto: bool) -> Mcs {
    let mut m = Mcs::default();
    let vacio: &[u8] = &[];
    let suya = l.eht.as_deref().unwrap_or(vacio);
    let suya_he = l.he.as_deref().unwrap_or(vacio);
    let mia = propia.eht.as_deref().unwrap_or(vacio);
    let mia_he = propia.he.as_deref().unwrap_or(vacio);
    let solo_20 = |he: &[u8]| en8(he, 6) & ANCHOS_HE == 0;
    // Flujos hasta el MCS 7, 9, 11 y 13. La de solo 20 MHz los trae aparte.
    let hasta_80 = |c: &[u8], corta: bool| {
        let en = |n: usize| en8(c, 11 + n);
        if corta { [en(0), en(1), en(2), en(3)] } else { [en(0), en(0), en(1), en(2)] }
    };
    let mut poner = |b: usize, rx: u8, tx: u8, bits: u32| {
        let n = (rx & 0xf).min(tx >> 4).min(flujos(l));
        for fila in m.iter_mut().take(usize::from(n)) {
            fila[b] |= bits;
        }
    };
    let rx = hasta_80(suya, somos_punto && solo_20(suya_he));
    let tx = hasta_80(mia, solo_20(mia_he));
    for (n, bits) in [0xff, 0x300, 0xc00, 0x3000].into_iter().enumerate() {
        poner(0, rx[n], tx[n], bits);
    }
    // Tras los de 80 MHz van los de 160 y los de 320, si los hay.
    let lugar = |c: &[u8], he: &[u8], b: usize| -> Option<usize> {
        let (a160, a320) = (en8(he, 6) & HE_160 != 0, en8(c, 2) & 2 != 0);
        let en = match b {
            1 if a160 => 14,
            2 if a320 => 14 + if a160 { 3 } else { 0 },
            _ => return None,
        };
        (c.len() >= en + 3).then_some(en)
    };
    for b in 1..3 {
        let (Some(r), Some(t)) = (lugar(suya, suya_he, b), lugar(mia, mia_he, b)) else { continue };
        if ancho_fw(l.ancho) < 2 + b as u8 {
            break;
        }
        for (n, bits) in [0x3ff, 0xc00, 0x3000].into_iter().enumerate() {
            poner(b, en8(suya, r + n), en8(mia, t + n), bits);
        }
    }
    m
}

/// Quien admite más de 20 MHz, los MCS altos o más de cuatro flujos sabe LDPC.
fn ldpc_eht(l: &EnlaceEstacion, somos_punto: bool) -> bool {
    let (he, eht) = (l.he.as_deref().unwrap_or(&[]), l.eht.as_deref().unwrap_or(&[]));
    if en8(he, 6) & 0x0e != 0 || en8(eht, 2) & 2 != 0 {
        return true;
    }
    let (altos, base) = if somos_punto { ([13, 14], 11) } else { ([12, 13], 11) };
    let n = en8(eht, base);
    altos.iter().any(|a| en8(eht, *a) != 0) || n & 0xf > 4 || n >> 4 > 4
}

/// A-MPDU más larga (exponente) y separación mínima que pide.
pub fn ampdu(l: &EnlaceEstacion) -> (u32, u32) {
    let (mut largo, mut separa) = l.ht.map_or((0, 0), |h| (u32::from(h[2] & 3), u32::from(h[2] >> 2 & 7)));
    if let Some(c) = l.he_6ghz {
        largo = u32::from(c >> 3 & 7);
        separa = u32::from(c & 7);
    } else if l.vht.is_some() {
        largo = vht_info(l) >> 23 & 7;
    }
    if let Some(he) = &l.he {
        largo += u32::from(en8(he, 3) >> 3 & 3);
    }
    if let Some(eht) = &l.eht {
        largo += u32::from(en8(eht, 1) & 1);
    }
    (largo.min(9), separa)
}

/// El A-MSDU más largo que recibe.
pub fn largo_amsdu(l: &EnlaceEstacion, banda: Banda) -> u16 {
    let de = |n: u32| match n {
        2 => 11454,
        1 => 7991,
        _ => 3895,
    };
    match (l.he_6ghz, &l.eht) {
        (Some(c), _) => de(u32::from(c >> 6 & 3)),
        (None, Some(eht)) if banda == Banda::G2 => de(u32::from(en8(eht, 0) >> 6)),
        _ if l.vht.is_some() => de(vht_info(l) & 3),
        _ if l.ht.is_some() => {
            if ht_info(l) & 0x800 != 0 {
                4095
            } else {
                3839
            }
        }
        _ => 0,
    }
}

// --- Relleno final ----------------------------------------------------------------------------

const SIN_RELLENO: u8 = 7;
const QAM4096: u8 = 6;

/// Por flujos y ancho: desde qué modulación pide 8 µs y desde cuál 16.
pub type Relleno = [[[u8; 2]; 5]; 2];

fn umbrales(d: &[u8], flujos: u32, mapa: u32, mut bit: usize, hereda: bool) -> Relleno {
    let mut r = [[[SIN_RELLENO; 2]; 5]; 2];
    let mut leer = || {
        let v = en16(d, bit / 8) >> (bit % 8) & 7;
        bit += 3;
        v as u8
    };
    for fila in r.iter_mut().take(flujos.min(2) as usize) {
        let mut ultimo = [SIN_RELLENO; 2];
        for (b, par) in fila.iter_mut().enumerate() {
            if mapa >> b & 1 != 0 {
                let alto = leer();
                ultimo = [leer(), alto];
                *par = ultimo;
            } else if hereda {
                *par = ultimo;
            }
        }
    }
    r
}

fn nominal(n: u8) -> Relleno {
    let par = match n {
        1 => [0, SIN_RELLENO],
        2 | 3 => [SIN_RELLENO, 0],
        _ => [SIN_RELLENO; 2],
    };
    [[par; 5]; 2]
}

/// Dónde empiezan los umbrales de PPE de HE: tras los mapas de MCS.
fn ppe_he(he: &[u8]) -> Option<&[u8]> {
    if en8(he, 12) & 0x80 == 0 {
        return None;
    }
    let f = en8(he, 6);
    he.get(17 + 4 + if f & HE_160 != 0 { 4 } else { 0 } + if f & 0x10 != 0 { 4 } else { 0 }..).filter(|p| !p.is_empty())
}

fn de_he(p: &[u8], hereda: bool) -> Relleno {
    umbrales(p, u32::from(p[0] & 7) + 1, u32::from(p[0] >> 3 & 0xf), 7, hereda)
}

/// `pkt_ext`: cuánto relleno pide según la modulación.
pub fn relleno(l: &EnlaceEstacion, somos_punto: bool) -> Relleno {
    let Some(he) = l.he.as_deref() else { return [[[0; 2]; 5]; 2] };
    let Some(eht) = l.eht.as_deref() else {
        return match (ppe_he(he), en8(he, 15) >> 6) {
            (Some(p), _) => de_he(p, false),
            (None, 3) => nominal(0),
            (None, n) => nominal(n),
        };
    };
    let pide = en8(eht, 7) >> 4 & 3;
    let mcs = if somos_punto && en8(he, 6) & ANCHOS_HE == 0 {
        4
    } else {
        3 + if en8(he, 6) & HE_160 != 0 { 3 } else { 0 } + if en8(eht, 2) & 2 != 0 { 3 } else { 0 }
    };
    if en8(eht, 7) & 8 != 0
        && let Some(p) = eht.get(11 + mcs..).filter(|p| p.len() >= 2)
    {
        let c = u32::from(en16(p, 0));
        return umbrales(p, (c & 0xf) + 1, c >> 4 & 0x1f, 9, true);
    }
    let Some(p) = ppe_he(he) else { return nominal(pide) };
    let mut r = de_he(p, true);
    for par in r.iter_mut().flatten() {
        if pide > 1 && par[1] == SIN_RELLENO {
            par[1] = QAM4096;
        } else if pide == 1 && *par == [SIN_RELLENO; 2] {
            par[0] = QAM4096;
        }
    }
    r
}

/// Los controles de HE que entiende (`htc_flags`).
pub fn controles(he: &[u8]) -> u32 {
    let mut b = u32::from(en8(he, 0) & 1);
    b |= match (en8(he, 2) & 1) << 1 | en8(he, 1) >> 7 {
        2 => 2 << 1,
        3 => 3 << 1,
        _ => 0,
    };
    for (byte, bit, vale) in [(2, 0x08, 0x10), (3, 0x02, 0x20), (4, 0x04, 0x40)] {
        if en8(he, byte) & bit != 0 {
            b |= vale;
        }
    }
    b
}

impl Chip {
    /// `TLC_MNG_CONFIG` de una estación en uno de sus enlaces.
    pub fn mandar_tasas(&mut self, k: usize, enlace: u8) -> Result<(), Fallo> {
        let s = &self.estaciones[k];
        let (i, e) = self.donde(s.e.interfaz, enlace)?;
        let (Some(sta), Some(l)) = (s.en(enlace), s.e.enlaces.iter().find(|l| l.enlace == enlace)) else { return Ok(()) };
        let (Some(canal), Some(contexto)) = (self.canal_de(i, e), self.interfaces[i].enlaces[e].contexto.and_then(|c| self.radiado(c))) else {
            return Ok(());
        };
        let punto = self.interfaces[i].i.modo == Modo::PuntoAcceso;
        let vacia = CapacidadesBanda::default();
        let mia = self.caps.bandas.iter().find(|b| b.banda == canal.banda).unwrap_or(&vacia);
        let ancho = l.ancho.min(canal.ancho);
        // Hasta que tenga sus claves, en 20 MHz.
        let abierto = if s.estado == EstadoEstacion::Autorizada { ancho_fw(ancho) } else { 0 };
        let dos = self.antenas_tx.count_ones() > 1;
        let (mio_he, mio_eht) = (mia.he.as_deref().unwrap_or(&[]), mia.eht.as_deref().unwrap_or(&[]));
        let mut marcas = 0;
        let (modo, mcs) = match (&l.eht, &l.he, &l.vht, &l.ht) {
            (Some(eht), Some(_), _, _) if !mio_eht.is_empty() => {
                if en8(eht, 7) & en8(mio_eht, 7) & 0x40 != 0 {
                    marcas |= marca::LTF_EXTRA;
                }
                if ldpc_eht(l, punto) {
                    marcas |= marca::LDPC;
                }
                (EHT, mcs_eht(l, mia, punto))
            }
            (_, Some(he), _, _) if !mio_he.is_empty() => {
                if dos && en8(he, 8) & 0x08 != 0 && (abierto <= 2 || en8(he, 13) & 0x80 != 0) {
                    marcas |= marca::STBC;
                }
                if en8(he, 7) & en8(mio_he, 7) & 0x20 != 0 {
                    marcas |= marca::LDPC;
                }
                if en8(he, 9) & 0x18 != 0 && en8(mio_he, 9) & 3 != 0 {
                    marcas |= marca::DCM;
                }
                (HE, mcs_he(he, mio_he, flujos(l)))
            }
            (_, _, Some(_), _) => {
                if dos && vht_info(l) & 0x700 != 0 {
                    marcas |= marca::STBC;
                }
                if self.m.ldpc && vht_info(l) & 0x10 != 0 {
                    marcas |= marca::LDPC;
                }
                (VHT, mcs_vht(l, ancho.mhz()))
            }
            (_, _, _, Some(h)) => {
                if dos && ht_info(l) & 0x300 != 0 {
                    marcas |= marca::STBC;
                }
                if self.m.ldpc && ht_info(l) & 1 != 0 {
                    marcas |= marca::LDPC;
                }
                let segundo = if smps(l) == 0 { 0 } else { u32::from(h[4]) };
                (HT, [[u32::from(h[3]), 0, 0], [segundo, 0, 0]])
            }
            _ => (NO_HT, Mcs::default()),
        };
        let mut corto = 0u8;
        if l.he.is_none() {
            let (h, v) = (ht_info(l), vht_info(l));
            corto = u8::from(h & 0x20 != 0) | u8::from(h & 0x40 != 0) << 1 | u8::from(v & 0x20 != 0) << 2 | u8::from(v & 0x40 != 0) << 3;
        }
        let cadenas = self.antenas_tx & 3;
        let tasas = l.tasas;
        let largo = largo_amsdu(l, canal.banda);
        let version = self.v(5, 0x0f, 4);
        let mut a = Arma::nueva();
        if version >= 5 {
            a.w(1u32.checked_shl(u32::from(sta)).unwrap_or(0)).w(contexto as u32);
            a.b(abierto).b(modo).b(cadenas).b(corto).h(marcas).h(tasas);
            for v in mcs.iter().flatten() {
                a.w(*v);
            }
            a.h(largo).h(0);
        } else if version == 4 {
            a.b(sta).ceros(3).b(abierto).b(modo).b(cadenas).b(corto).h(marcas).h(tasas);
            for v in mcs.iter().flatten() {
                a.h(*v as u16);
            }
            a.h(largo).h(0);
        } else {
            a.b(sta).ceros(3).b(abierto).b(modo).b(cadenas).b(0).h(marcas).h(tasas);
            for fila in &mcs {
                a.h(fila[0] as u16).h(fila[1] as u16);
            }
            a.h(largo).b(corto).b(0);
            if version == 3 {
                a.w(0);
            }
        }
        self.t.orden_suelta(5, 0x0f, &a.0)
    }

    /// El firmware cambió de tasa con una estación.
    pub fn aviso_tasa(&mut self, p: &Paq) {
        let d = &p.datos;
        let (sta, que) = (en8(d, 0), en32(d, 4));
        let Some(k) = self.de_fw(sta) else { return };
        if que & 1 != 0 {
            self.estaciones[k].m.tasa_tx = del_chip(en32(d, 8), self.escrita);
        }
        if que & 2 != 0 && d.len() >= 20 {
            self.junta_del_firmware(k, sta, en32(d, 12), en32(d, 16));
        }
    }
}
