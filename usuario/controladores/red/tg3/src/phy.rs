//! El enlace: PHY de cobre interno, SerDes de 1000BASE-X por registros MII y
//! fibra TBI.

use controlador::familias::red::{EstadoEnlace, Negociar, velocidades};
use controlador::espera;

use crate::acceso::Acceso;
use crate::ident::Asic;
use crate::regs::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Medio {
    Cobre,
    /// 1000BASE-X por el PHY, con registros MII (5714S, 5780S, 5717S…).
    SerdesMii,
    /// TBI: el MAC negocia solo o por `SG_DIG` (5704S).
    Fibra,
}

/// El enlace y lo que se negoció de pausas.
#[derive(Clone, Copy, Debug, Default)]
pub struct Enlace {
    pub estado: EstadoEnlace,
    pub pausa_rx: bool,
    pub pausa_tx: bool,
}

const BMCR: u32 = 0;
const BMSR: u32 = 1;
const ID1: u32 = 2;
const ID2: u32 = 3;
const ADVERTISE: u32 = 4;
const LPA: u32 = 5;
const CTRL1000: u32 = 9;
const STAT1000: u32 = 10;
const AUX_CTRL: u32 = 0x18;
const AUX_STAT: u32 = 0x19;

/// Los 10/100 del 5906 llevan otro PHY, sin los registros propios.
fn fet(a: &Acceso) -> bool {
    a.chip.asic == Asic::A5906
}

fn solo_100(a: &Acceso, limitado: bool) -> bool {
    fet(a) || limitado
}

/// El identificador del PHY; `None` si no contesta nada.
pub fn identificar(a: &Acceso) -> Option<u32> {
    let (i1, i2) = (a.phy_leer(ID1)?, a.phy_leer(ID2)?);
    let id = u32::from(i1) << 16 | u32::from(i2);
    (id != 0 && id != u32::MAX && i1 != 0xffff).then_some(id)
}

/// Reinicia el PHY y aplica sus arreglos.
pub fn iniciar(a: &Acceso, medio: Medio, id: u32, grandes: bool) -> bool {
    if a.chip.asic == Asic::A5906 {
        a.fijar(GRC_MISC_CFG, a.leer(GRC_MISC_CFG) & !MISC_EPHY_IDDQ, 40);
    }
    if medio == Medio::Fibra {
        return true;
    }
    a.phy_escribir(BMCR, 0x8000);
    if !espera::hasta(50_000, || a.phy_leer(BMCR).is_some_and(|v| v & 0x8000 == 0)) {
        return false;
    }
    espera::pausa_us(40);
    if medio != Medio::Cobre || fet(a) {
        return true;
    }
    // Los BCM5401 de las primeras placas 5700 necesitan estos coeficientes.
    if id & 0xffff_fff0 == 0x0020_6050 {
        a.phy_escribir(AUX_CTRL, 0x4c20);
        for (r, v) in [(0x12, 0x1804), (0x13, 0x1204), (0x8006, 0x0132), (0x8006, 0x0232), (0x201f, 0x0a20)] {
            a.dsp_escribir(r, v);
        }
        espera::pausa_us(40);
    }
    // Errores de bit o fluctuación en los primeros PHY 575x.
    if matches!(a.chip.asic, Asic::A5750 | Asic::A5752) || a.chip.g5755() && !a.chip.g57765() {
        // Abrir el acceso al procesador de señal (con 6 dB de envío).
        a.phy_escribir(AUX_CTRL, 0x0c00);
        if matches!(a.chip.asic, Asic::A5750 | Asic::A5752) {
            a.dsp_escribir(0x000a, 0x310b);
            a.dsp_escribir(0x201f, 0x9506);
            a.dsp_escribir(0x401f, 0x14e2);
        } else {
            a.dsp_escribir(0x000a, 0x010b);
        }
        a.phy_escribir(AUX_CTRL, 0x0400);
    }
    // MDI-X automático forzable y el ajuste de cableado («wirespeed»).
    a.phy_escribir(AUX_CTRL, 0x7007);
    if let Some(v) = a.phy_leer(AUX_CTRL) {
        let mut v = v | 0x8000;
        if a.chip.g5705() {
            v |= 0x0200;
        }
        if a.chip.g5705() && a.chip.rev != 0x3000 {
            v |= 0x0010;
        }
        a.phy_escribir(AUX_CTRL, v & !0x7 | 0x7);
    }
    if grandes && let Some(v) = a.phy_leer(0x10) {
        a.phy_escribir(0x10, v | 0x0001);
    }
    true
}

/// Lo que se anuncia en los registros 4 y 9.
fn anuncio(como: Negociar, limitado: bool) -> (u16, u16) {
    let v = match como {
        Negociar::Solo(v) => v,
        _ => velocidades::M10 | velocidades::M100 | velocidades::G1,
    };
    let mut a = 0x0001 | 0x0400 | 0x0800;
    if v & velocidades::M10 != 0 {
        a |= 0x0020 | 0x0040;
    }
    if v & velocidades::M100 != 0 {
        a |= 0x0080 | 0x0100;
    }
    let mut g = 0;
    if v & velocidades::G1 != 0 && !limitado {
        g = 0x0100 | 0x0200;
    }
    (a, g)
}

/// Negocia o fija la velocidad.
pub fn negociar(a: &Acceso, medio: Medio, como: Negociar, limitado: bool) {
    match medio {
        Medio::Fibra => fibra_negociar(a, como),
        Medio::SerdesMii => {
            if let Negociar::Fijo(..) = como {
                a.phy_escribir(BMCR, 0x0140);
            } else {
                a.phy_escribir(ADVERTISE, 0x0020 | 0x0080 | 0x0100);
                a.phy_escribir(BMCR, 0x1200);
            }
        }
        Medio::Cobre => {
            if let Negociar::Fijo(v, completo) = como {
                let mut b = if completo { 0x0100 } else { 0 };
                b |= match v {
                    100 => 0x2000,
                    1000 => 0x0040,
                    _ => 0,
                };
                // Se tira el enlace para que el otro lado lo vuelva a ver.
                a.phy_escribir(BMCR, 0x4000);
                espera::hasta(15_000, || {
                    let _ = a.phy_leer(BMSR);
                    a.phy_leer(BMSR).is_some_and(|s| s & 0x0004 == 0)
                });
                a.phy_escribir(BMCR, b);
            } else {
                let (adv, g) = anuncio(como, solo_100(a, limitado));
                a.phy_escribir(ADVERTISE, adv);
                if !solo_100(a, limitado) {
                    // Los 5701 A0 y B0 tienen que ser el maestro.
                    let maestro = if matches!(a.chip.rev, 0x0000 | 0x0100) { 0x1800 } else { 0 };
                    a.phy_escribir(CTRL1000, g | maestro);
                }
                a.phy_escribir(BMCR, 0x1200);
            }
        }
    }
}

fn fibra_negociar(a: &Acceso, como: Negociar) {
    let automatico = !matches!(como, Negociar::Fijo(..));
    a.fijar(MAC_TX_AUTO_NEG, 0, 40);
    if a.chip.asic == Asic::A5704 {
        // Preénfasis del SerDes y negociación del propio bloque.
        a.escribir(MAC_SERDES_CFG, a.leer(MAC_SERDES_CFG) & 0xffff_f000 | 0x880);
        // CRC limpio, dúplex y enlace locales, velocidad 1000, fibra y GBIC.
        let comun = 0x0100_0000 | 0x0020_0000 | 0x0010_0000 | 0x0008_0000 | 0x8000 | 0x0400;
        if automatico {
            // Negociación por hardware anunciando pausa.
            let auto = comun | 0x8000_0000 | 0x0800;
            a.fijar(SG_DIG_CTRL, auto | 0x4000_0000, 5);
            a.fijar(SG_DIG_CTRL, auto, 40);
        } else {
            a.fijar(SG_DIG_CTRL, comun, 40);
        }
    }
    a.fijar(MAC_STATUS, STATUS_SYNC_CHANGED | STATUS_CFG_CHANGED, 40);
}

/// Lee cómo está el enlace.
pub fn leer(a: &Acceso, medio: Medio) -> Enlace {
    match medio {
        Medio::Cobre => leer_cobre(a),
        Medio::SerdesMii => {
            // El enlace se anota hasta que se lee: dos veces.
            let _ = a.phy_leer(BMSR);
            if a.phy_leer(BMSR).is_none_or(|s| s == 0xffff || s & 0x0004 == 0) {
                return Enlace::default();
            }
            let comun = a.phy_leer(ADVERTISE).unwrap_or(0) & a.phy_leer(LPA).unwrap_or(0);
            let auto = a.phy_leer(BMCR).unwrap_or(0) & 0x1000 != 0;
            let completo = !auto || comun & 0x0020 != 0;
            armar(1000, completo, comun & 0x0080 != 0, comun & 0x0080 != 0)
        }
        Medio::Fibra => {
            let s = a.leer(MAC_STATUS);
            a.escribir(MAC_STATUS, STATUS_SYNC_CHANGED | STATUS_CFG_CHANGED | STATUS_LNKSTATE_CHANGED);
            let negociado = if a.chip.asic == Asic::A5704 && a.leer(SG_DIG_CTRL) & 0x8000_0000 != 0 {
                a.leer(SG_DIG_STATUS) & 0x2 != 0 || s & STATUS_PCS_SYNCED != 0
            } else {
                s & STATUS_PCS_SYNCED != 0 && s & STATUS_SIGNAL_DET != 0
            };
            if !negociado || s & STATUS_PCS_SYNCED == 0 {
                return Enlace::default();
            }
            let pareja = if a.chip.asic == Asic::A5704 { a.leer(SG_DIG_STATUS) & 0x0008_0000 != 0 } else { false };
            armar(1000, true, pareja, pareja)
        }
    }
}

fn armar(velocidad: u32, completo: bool, pausa_rx: bool, pausa_tx: bool) -> Enlace {
    Enlace {
        estado: EstadoEnlace { arriba: true, velocidad, duplex: if completo { 2 } else { 1 } },
        pausa_rx: completo && pausa_rx,
        pausa_tx: completo && pausa_tx,
    }
}

fn leer_cobre(a: &Acceso) -> Enlace {
    let _ = a.phy_leer(BMSR);
    let Some(s) = a.phy_leer(BMSR) else { return Enlace::default() };
    if s == 0xffff || s & 0x0004 == 0 {
        return Enlace::default();
    }
    let auto = a.phy_leer(BMCR).unwrap_or(0) & 0x1000 != 0;
    if auto && s & 0x0020 == 0 {
        return Enlace::default();
    }
    let (mio, suyo) = (a.phy_leer(ADVERTISE).unwrap_or(0), a.phy_leer(LPA).unwrap_or(0));
    let (velocidad, completo) = if fet(a) {
        let bmcr = a.phy_leer(BMCR).unwrap_or(0);
        let comun = mio & suyo;
        if !auto {
            (if bmcr & 0x2000 != 0 { 100 } else { 10 }, bmcr & 0x0100 != 0)
        } else if comun & 0x0180 != 0 {
            (100, comun & 0x0100 != 0)
        } else {
            (10, comun & 0x0040 != 0)
        }
    } else {
        match a.phy_leer(AUX_STAT).unwrap_or(0) & 0x0700 {
            0x0100 => (10, false),
            0x0200 => (10, true),
            0x0300 => (100, false),
            0x0500 => (100, true),
            0x0600 => (1000, false),
            0x0700 => (1000, true),
            _ => return Enlace::default(),
        }
    };
    let _ = a.phy_leer(STAT1000);
    // Resolución de pausas de 802.3 (tabla 28B-3).
    let (sim, asim) = (mio & suyo & 0x0400 != 0, mio & suyo & 0x0800 != 0);
    let (rx, tx) = if sim {
        (true, true)
    } else if asim {
        (mio & 0x0400 != 0, suyo & 0x0400 != 0)
    } else {
        (false, false)
    };
    armar(velocidad, completo, auto && rx, auto && tx)
}

/// Pone el MAC como el enlace.
pub fn aplicar(a: &Acceso, medio: Medio, e: Enlace, rx_modo: &mut u32, tx_modo: &mut u32) {
    let mut modo = a.leer(MAC_MODE) & !(MODE_PORT_MASK | MODE_HALF_DUPLEX);
    modo |= match medio {
        Medio::Fibra => MODE_PORT_TBI,
        _ if e.estado.arriba && e.estado.velocidad < 1000 => MODE_PORT_MII,
        _ if fet(a) => MODE_PORT_MII,
        _ => MODE_PORT_GMII,
    };
    if e.estado.duplex == 1 {
        modo |= MODE_HALF_DUPLEX;
    }
    // Las luces del 5700 miran otra polaridad según la velocidad.
    if a.chip.asic == Asic::A5700 && medio == Medio::Cobre {
        modo &= !MODE_LINK_POLARITY;
        if e.estado.arriba && e.estado.velocidad == 10 {
            modo |= MODE_LINK_POLARITY;
        }
    }
    a.fijar(MAC_MODE, modo, 40);
    *rx_modo = *rx_modo & !RX_MODE_FLOW_CTRL | if e.pausa_rx { RX_MODE_FLOW_CTRL } else { 0 };
    *tx_modo = *tx_modo & !TX_MODE_FLOW_CTRL | if e.pausa_tx { TX_MODE_FLOW_CTRL } else { 0 };
    a.fijar(MAC_RX_MODE, *rx_modo, 10);
    a.fijar(MAC_TX_MODE, *tx_modo, 10);
}
