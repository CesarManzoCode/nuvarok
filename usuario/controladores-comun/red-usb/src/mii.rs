//! El PHY por registros MII (IEEE 802.3, cláusula 22), para los chips que lo
//! dejan ver así.

use controlador::Fallo;
use controlador::familias::red::{EstadoEnlace, Negociar, velocidades};

pub const BMCR: u8 = 0;
pub const BMSR: u8 = 1;
pub const ANAR: u8 = 4;
pub const ANLPAR: u8 = 5;
pub const GBCR: u8 = 9;
pub const GBSR: u8 = 10;

pub const BMCR_REINICIO: u16 = 0x8000;
pub const BMCR_100: u16 = 0x2000;
pub const BMCR_AUTO: u16 = 0x1000;
pub const BMCR_APAGAR: u16 = 0x0800;
pub const BMCR_RENEGOCIAR: u16 = 0x0200;
pub const BMCR_COMPLETO: u16 = 0x0100;
pub const BMCR_1000: u16 = 0x0040;
const BMSR_ENLACE: u16 = 0x0004;
const BMSR_NEGOCIADO: u16 = 0x0020;

pub trait Mii {
    fn mii_leer(&mut self, reg: u8) -> Result<u16, Fallo>;
    fn mii_escribir(&mut self, reg: u8, valor: u16) -> Result<(), Fallo>;
}

/// Anuncia y (re)negocia, o fija la velocidad.
pub fn negociar(phy: &mut impl Mii, como: Negociar, gigabit: bool) -> Result<(), Fallo> {
    if let Negociar::Fijo(mbit, completo) = como {
        let velocidad = match mbit {
            10 => 0,
            100 => BMCR_100,
            _ => return Err(Fallo::no_soportado("fijar esa velocidad sin autonegociar (1000BASE-T la exige)")),
        };
        return phy.mii_escribir(BMCR, velocidad | if completo { BMCR_COMPLETO } else { 0 });
    }
    let pide = match como {
        Negociar::Solo(v) => v,
        _ => velocidades::M10 | velocidades::M100 | velocidades::G1,
    };
    // Selector 802.3 y las dos pausas; 10 y 100, medio y completo.
    let mut anar: u16 = 0x0001 | 0x0400 | 0x0800;
    if pide & velocidades::M10 != 0 {
        anar |= 0x0020 | 0x0040;
    }
    if pide & velocidades::M100 != 0 {
        anar |= 0x0080 | 0x0100;
    }
    phy.mii_escribir(ANAR, anar)?;
    if gigabit {
        phy.mii_escribir(GBCR, if pide & velocidades::G1 != 0 { 0x0200 } else { 0 })?;
    }
    phy.mii_escribir(BMCR, BMCR_AUTO | BMCR_RENEGOCIAR)
}

/// El enlace según lo que anunció cada extremo.
pub fn enlace(phy: &mut impl Mii, gigabit: bool) -> Result<EstadoEnlace, Fallo> {
    // El bit de enlace queda enclavado en 0 tras una caída: se lee dos veces.
    phy.mii_leer(BMSR)?;
    let bmsr = phy.mii_leer(BMSR)?;
    if bmsr == 0xffff || bmsr & BMSR_ENLACE == 0 {
        return Ok(EstadoEnlace::default());
    }
    let bmcr = phy.mii_leer(BMCR)?;
    let (velocidad, completo) = if bmcr & BMCR_AUTO == 0 {
        let v = if bmcr & BMCR_1000 != 0 { 1000 } else if bmcr & BMCR_100 != 0 { 100 } else { 10 };
        (v, bmcr & BMCR_COMPLETO != 0)
    } else if bmsr & BMSR_NEGOCIADO == 0 {
        return Ok(EstadoEnlace::default());
    } else {
        let mil = if gigabit { phy.mii_leer(GBCR)? & (phy.mii_leer(GBSR)? >> 2) } else { 0 };
        let comun = phy.mii_leer(ANAR)? & phy.mii_leer(ANLPAR)?;
        match () {
            _ if mil & 0x0200 != 0 => (1000, true),
            _ if mil & 0x0100 != 0 => (1000, false),
            _ if comun & 0x0100 != 0 => (100, true),
            _ if comun & 0x0080 != 0 => (100, false),
            _ if comun & 0x0040 != 0 => (10, true),
            _ => (10, false),
        }
    };
    Ok(EstadoEnlace { arriba: true, velocidad, duplex: if completo { 2 } else { 1 } })
}
