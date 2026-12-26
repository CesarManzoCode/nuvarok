//! El PHY visto por sus registros de IEEE 802.3 (cláusula 22), con los de la
//! cláusula 45 por el camino indirecto de los registros 13 y 14.

use controlador::Fallo;
use controlador::familias::red::{EstadoEnlace, Negociar, velocidades};

pub const BMCR: u8 = 0;
pub const BMSR: u8 = 1;
pub const ID1: u8 = 2;
pub const ID2: u8 = 3;
pub const ANAR: u8 = 4;
pub const ANLPAR: u8 = 5;
pub const GBCR: u8 = 9;
pub const GBSR: u8 = 10;
const MMD_CONTROL: u8 = 13;
const MMD_DATO: u8 = 14;

pub const BMCR_REINICIO: u16 = 1 << 15;
pub const BMCR_100: u16 = 1 << 13;
pub const BMCR_AUTONEGOCIAR: u16 = 1 << 12;
pub const BMCR_APAGADO: u16 = 1 << 11;
pub const BMCR_RENEGOCIAR: u16 = 1 << 9;
pub const BMCR_COMPLETO: u16 = 1 << 8;
const BMSR_ENLACE: u16 = 1 << 2;
const BMSR_NEGOCIADO: u16 = 1 << 5;
const ANAR_SELECTOR: u16 = 0x0001;
const ANAR_10M: u16 = 1 << 5;
const ANAR_10C: u16 = 1 << 6;
const ANAR_100M: u16 = 1 << 7;
const ANAR_100C: u16 = 1 << 8;
/// Pausa simétrica y asimétrica.
const ANAR_PAUSA: u16 = 3 << 10;
const GBCR_MEDIO: u16 = 1 << 8;
const GBCR_COMPLETO: u16 = 1 << 9;

/// El acceso al PHY que da cada chip.
pub trait Mdio {
    fn leer(&mut self, registro: u8) -> Result<u16, Fallo>;
    fn escribir(&mut self, registro: u8, valor: u16) -> Result<(), Fallo>;

    /// Deja apuntado el registro `registro` del dispositivo `mmd`.
    fn apuntar_mmd(&mut self, mmd: u8, registro: u16) -> Result<(), Fallo> {
        self.escribir(MMD_CONTROL, u16::from(mmd))?;
        self.escribir(MMD_DATO, registro)?;
        self.escribir(MMD_CONTROL, 0x4000 | u16::from(mmd))
    }

    fn leer_mmd(&mut self, mmd: u8, registro: u16) -> Result<u16, Fallo> {
        self.apuntar_mmd(mmd, registro)?;
        self.leer(MMD_DATO)
    }

    fn escribir_mmd(&mut self, mmd: u8, registro: u16, valor: u16) -> Result<(), Fallo> {
        self.apuntar_mmd(mmd, registro)?;
        self.escribir(MMD_DATO, valor)
    }
}

/// Anuncia lo que se pide y vuelve a negociar. `gigabit` dice si el chip llega
/// a 1000. Fijar 1000 sin negociar no existe en cobre: se anuncia solo eso.
pub fn negociar(phy: &mut dyn Mdio, como: Negociar, gigabit: bool) -> Result<(), Fallo> {
    let todas = velocidades::M10 | velocidades::M100 | if gigabit { velocidades::G1 } else { 0 };
    let pedidas = match como {
        Negociar::Todo => todas,
        Negociar::Solo(v) => v & todas,
        Negociar::Fijo(1000, true) if gigabit => velocidades::G1,
        Negociar::Fijo(v, completo) => {
            if v != 10 && v != 100 {
                return Err(Fallo::no_soportado("fijar esa velocidad"));
            }
            let mut c = if v == 100 { BMCR_100 } else { 0 };
            if completo {
                c |= BMCR_COMPLETO;
            }
            return phy.escribir(BMCR, c);
        }
    };
    if pedidas == 0 {
        return Err(Fallo::no_soportado("anunciar ninguna de esas velocidades"));
    }
    let mut anar = ANAR_SELECTOR | ANAR_PAUSA;
    if pedidas & velocidades::M10 != 0 {
        anar |= ANAR_10M | ANAR_10C;
    }
    if pedidas & velocidades::M100 != 0 {
        anar |= ANAR_100M | ANAR_100C;
    }
    phy.escribir(ANAR, anar)?;
    if gigabit {
        let gb = if pedidas & velocidades::G1 != 0 { GBCR_COMPLETO } else { 0 };
        let previo = phy.leer(GBCR)?;
        phy.escribir(GBCR, previo & !(GBCR_MEDIO | GBCR_COMPLETO) | gb)?;
    }
    phy.escribir(BMCR, BMCR_AUTONEGOCIAR | BMCR_RENEGOCIAR)
}

/// El enlace según los registros estándar.
pub fn enlace(phy: &mut dyn Mdio, gigabit: bool) -> Result<EstadoEnlace, Fallo> {
    // El bit de enlace se queda en 0 tras una caída hasta que se lee.
    phy.leer(BMSR)?;
    let estado = phy.leer(BMSR)?;
    if estado == u16::MAX || estado & BMSR_ENLACE == 0 {
        return Ok(EstadoEnlace::default());
    }
    let control = phy.leer(BMCR)?;
    let (velocidad, duplex) = if control & BMCR_AUTONEGOCIAR == 0 {
        let v = if control & (1 << 6) != 0 { 1000 } else if control & BMCR_100 != 0 { 100 } else { 10 };
        (v, if control & BMCR_COMPLETO != 0 { 2 } else { 1 })
    } else if estado & BMSR_NEGOCIADO == 0 {
        return Ok(EstadoEnlace::default());
    } else {
        let (nuestro, suyo) = if gigabit { (phy.leer(GBCR)?, phy.leer(GBSR)?) } else { (0, 0) };
        // Lo del otro extremo está dos bits más arriba que lo propio.
        let comun_g = nuestro & (suyo >> 2);
        let comun = phy.leer(ANAR)? & phy.leer(ANLPAR)?;
        if comun_g & GBCR_COMPLETO != 0 {
            (1000, 2)
        } else if comun_g & GBCR_MEDIO != 0 {
            (1000, 1)
        } else if comun & ANAR_100C != 0 {
            (100, 2)
        } else if comun & ANAR_100M != 0 {
            (100, 1)
        } else if comun & ANAR_10C != 0 {
            (10, 2)
        } else {
            (10, 1)
        }
    };
    Ok(EstadoEnlace { arriba: true, velocidad, duplex })
}

/// Anuncia o deja de anunciar Energy-Efficient Ethernet (MMD 7, registro 60:
/// 100BASE-TX y 1000BASE-T). Hace falta renegociar después.
pub fn anunciar_eee(phy: &mut dyn Mdio, si: bool) -> Result<(), Fallo> {
    phy.escribir_mmd(7, 60, if si { 0x0006 } else { 0 })
}

/// Apaga o enciende el PHY.
pub fn apagar(phy: &mut dyn Mdio, apagado: bool) -> Result<(), Fallo> {
    let c = phy.leer(BMCR)?;
    phy.escribir(BMCR, c & !BMCR_APAGADO | if apagado { BMCR_APAGADO } else { 0 })
}
