//! El PHY por MDIO (registro `MDIC`, y por I²C en los SGMII sin MDIO) y lo que
//! la norma IEEE 802.3 (cláusulas 22, 28, 40 y 45) dice de la autonegociación.

use alloc::format;
use alloc::string::String;

use controlador::familias::red::{Negociar, velocidades};
use controlador::{Causa, Fallo, espera};

use crate::regs::{self, Regs};
use crate::semaforo::{self, Cerrojo};

pub const BMCR: u8 = 0;
pub const BMSR: u8 = 1;
pub const ID1: u8 = 2;
pub const ID2: u8 = 3;
pub const ANAR: u8 = 4;
pub const ANLPAR: u8 = 5;
pub const GTCR: u8 = 9;
pub const GTSR: u8 = 10;
const MMD_CONTROL: u8 = 13;
const MMD_DATO: u8 = 14;

pub const BMCR_1000: u16 = 1 << 6;
pub const BMCR_DUPLEX: u16 = 1 << 8;
pub const BMCR_REINICIAR_AN: u16 = 1 << 9;
pub const BMCR_APAGADO: u16 = 1 << 11;
pub const BMCR_AN: u16 = 1 << 12;
pub const BMCR_100: u16 = 1 << 13;

const ANAR_SELECTOR: u16 = 1;
const ANAR_10H: u16 = 1 << 5;
const ANAR_10F: u16 = 1 << 6;
const ANAR_100H: u16 = 1 << 7;
const ANAR_100F: u16 = 1 << 8;
pub const ANAR_PAUSA: u16 = 1 << 10;
pub const ANAR_PAUSA_ASIM: u16 = 1 << 11;
const GTCR_1000H: u16 = 1 << 8;
const GTCR_1000F: u16 = 1 << 9;

/// MMD 7 (autonegociación), registro 0x20: anuncio de 2.5GBASE-T.
const MMD_AN: u8 = 7;
const AN_10GBT: u16 = 0x20;
const AN_ADV_2500: u16 = 1 << 7;

const MDIC_LEER: u32 = 2 << 26;
const MDIC_ESCRIBIR: u32 = 1 << 26;
const MDIC_LISTO: u32 = 1 << 28;
const MDIC_ERROR: u32 = 1 << 30;

const I2C_LEER: u32 = 1 << 27;
const I2C_LISTO: u32 = 1 << 29;
const I2C_ERROR: u32 = 1 << 31;

/// Un PHY: en qué dirección, con qué cerrojo y por qué camino.
#[derive(Clone, Copy, Debug)]
pub struct Phy {
    pub direccion: u8,
    pub cerrojo: Cerrojo,
    pub i2c: bool,
    /// 82547: no anunciar semidúplex (su FIFO de envío se cuelga).
    pub solo_completo: bool,
    /// 82543 de cobre: MDIO a mano por las patillas de `CTRL`.
    pub patillas: bool,
}

impl Phy {
    pub fn nuevo(direccion: u8, cerrojo: Cerrojo) -> Phy {
        Phy { direccion, cerrojo, i2c: false, solo_completo: false, patillas: false }
    }

    /// Una transacción sin cerrojo: para quien ya lo tiene tomado.
    pub fn transaccion(&self, regs: &Regs, registro: u8, escribir: Option<u16>) -> Result<u16, Fallo> {
        if self.patillas {
            return Ok(self.a_mano(regs, registro, escribir));
        }
        let base = (u32::from(registro) << 16) | (u32::from(self.direccion) << if self.i2c { 24 } else { 21 });
        let (d, orden, listo, error) = if self.i2c {
            // En I²C los dos bytes del registro van al revés.
            let orden = match escribir {
                Some(v) => base | u32::from(v.swap_bytes()),
                None => base | I2C_LEER,
            };
            (regs::I2CCMD, orden, I2C_LISTO, I2C_ERROR)
        } else {
            let orden = match escribir {
                Some(v) => base | MDIC_ESCRIBIR | u32::from(v),
                None => base | MDIC_LEER,
            };
            (regs::MDIC, orden, MDIC_LISTO, MDIC_ERROR)
        };
        regs.escribir(d, orden);
        let mut v = 0;
        let termino = espera::hasta(20_000, || {
            v = regs.leer(d);
            v & (listo | error) != 0
        });
        if !termino || v & error != 0 {
            return Err(Fallo::nuevo(
                if termino { Causa::Protocolo } else { Causa::PlazoVencido },
                format!("PHY {} registro {}: la orden {:#010x} quedó en {:#010x}", self.direccion, registro, orden, v),
            ));
        }
        Ok(if self.i2c { (v as u16).swap_bytes() } else { v as u16 })
    }

    /// Una transacción de la cláusula 22 bit a bit. No hay forma de saber si
    /// falló: sin PHY se lee todo unos.
    fn a_mano(&self, regs: &Regs, registro: u8, escribir: Option<u16>) -> u16 {
        // SWDPIN2 es MDIO y SWDPIN3 MDC; SWDPIO2/3 los ponen de salida.
        const MDIO: u32 = 1 << 20;
        const MDC: u32 = 1 << 21;
        const MDIO_SALE: u32 = 1 << 24;
        const MDC_SALE: u32 = 1 << 25;
        let poner = |v: u32| {
            regs.escribir(regs::CTRL, v);
            regs.asentar();
            espera::pausa_us(10);
        };
        let pulso = |v: u32| {
            poner(v | MDC);
            poner(v & !MDC);
        };
        let mut ctrl = regs.leer(regs::CTRL) | MDIO_SALE | MDC_SALE;
        let sacar = |ctrl: &mut u32, valor: u32, bits: u32| {
            for n in (0..bits).rev() {
                *ctrl = if valor & (1 << n) != 0 { *ctrl | MDIO } else { *ctrl & !MDIO };
                poner(*ctrl);
                pulso(*ctrl);
            }
        };
        sacar(&mut ctrl, u32::MAX, 32);
        let (registro, phy) = (u32::from(registro), u32::from(self.direccion));
        if let Some(v) = escribir {
            // Inicio 01, escribir 01, PHY, registro, giro 10 y el dato.
            let orden = (1 << 30) | (1 << 28) | (phy << 23) | (registro << 18) | (2 << 16) | u32::from(v);
            sacar(&mut ctrl, orden, 32);
            return v;
        }
        sacar(&mut ctrl, (1 << 12) | (2 << 10) | (phy << 5) | registro, 14);
        ctrl &= !(MDIO_SALE | MDIO);
        poner(ctrl);
        pulso(ctrl);
        let mut v = 0u16;
        for _ in 0..16 {
            poner(ctrl | MDC);
            v = (v << 1) | u16::from(regs.leer(regs::CTRL) & MDIO != 0);
            poner(ctrl & !MDC);
        }
        pulso(ctrl);
        v
    }

    pub fn leer(&self, regs: &Regs, registro: u8) -> Result<u16, Fallo> {
        let _c = semaforo::tomar(regs, self.cerrojo)?;
        self.transaccion(regs, registro, None)
    }

    pub fn escribir(&self, regs: &Regs, registro: u8, valor: u16) -> Result<(), Fallo> {
        let _c = semaforo::tomar(regs, self.cerrojo)?;
        self.transaccion(regs, registro, Some(valor)).map(|_| ())
    }

    pub fn cambiar(&self, regs: &Regs, registro: u8, quitar: u16, poner: u16) -> Result<(), Fallo> {
        let v = self.leer(regs, registro)?;
        self.escribir(regs, registro, v & !quitar | poner)
    }

    /// El identificador del PHY; `None` si no hay nadie en esa dirección.
    pub fn identificador(&self, regs: &Regs) -> Option<u32> {
        let alto = self.leer(regs, ID1).ok()?;
        let bajo = self.leer(regs, ID2).ok()?;
        let id = (u32::from(alto) << 16) | u32::from(bajo);
        (alto != 0 && alto != u16::MAX).then_some(id)
    }

    /// Busca un PHY entre las direcciones dadas y se queda con ella.
    pub fn buscar(&mut self, regs: &Regs, direcciones: &[u8]) -> Result<u32, Fallo> {
        for &d in direcciones {
            self.direccion = d;
            if let Some(id) = self.identificador(regs) {
                return Ok(id);
            }
        }
        Err(Fallo::protocolo(format!("ningún PHY contesta en las direcciones {:?}", direcciones)))
    }

    /// Registro de un MMD (cláusula 45) a través de los registros 13 y 14.
    pub fn mmd(&self, regs: &Regs, mmd: u8, registro: u16, escribir: Option<u16>) -> Result<u16, Fallo> {
        let _c = semaforo::tomar(regs, self.cerrojo)?;
        self.transaccion(regs, MMD_CONTROL, Some(u16::from(mmd)))?;
        self.transaccion(regs, MMD_DATO, Some(registro))?;
        self.transaccion(regs, MMD_CONTROL, Some((1 << 14) | u16::from(mmd)))?;
        let v = match escribir {
            Some(v) => self.transaccion(regs, MMD_DATO, Some(v)).map(|_| v),
            None => self.transaccion(regs, MMD_DATO, None),
        };
        self.transaccion(regs, MMD_CONTROL, Some(0))?;
        v
    }

    /// Enciende el PHY y pide el enlace como diga `como`. `maximas` son las
    /// velocidades que el chip admite (bits de `velocidades`).
    pub fn negociar(&self, regs: &Regs, como: Negociar, maximas: u32) -> Result<(), Fallo> {
        let pedidas = match como {
            Negociar::Todo => maximas,
            Negociar::Solo(v) => v & maximas,
            Negociar::Fijo(mbit, completo) => {
                if self.solo_completo && !completo {
                    return Err(Fallo::no_soportado("el semidúplex en este chip (errata de su FIFO)"));
                }
                // 1000BASE-T no existe sin autonegociar (802.3, 40.5).
                let bits = match mbit {
                    10 => 0,
                    100 => BMCR_100,
                    _ => return Err(Fallo::nuevo(Causa::Argumento, format!("{} Mbit/s no se puede fijar sin autonegociar", mbit))),
                };
                return self.escribir(regs, BMCR, bits | if completo { BMCR_DUPLEX } else { 0 });
            }
        };
        if pedidas == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "ninguna de las velocidades pedidas la admite el chip"));
        }
        let mut anar = ANAR_SELECTOR | ANAR_PAUSA | ANAR_PAUSA_ASIM;
        if pedidas & velocidades::M10 != 0 {
            anar |= ANAR_10H | ANAR_10F;
        }
        if pedidas & velocidades::M100 != 0 {
            anar |= ANAR_100H | ANAR_100F;
        }
        if self.solo_completo {
            anar &= !(ANAR_10H | ANAR_100H);
        }
        self.escribir(regs, ANAR, anar)?;
        if maximas & velocidades::G1 != 0 {
            let g = if pedidas & velocidades::G1 != 0 { GTCR_1000F } else { 0 };
            self.cambiar(regs, GTCR, GTCR_1000F | GTCR_1000H, g)?;
        }
        if maximas & velocidades::G2_5 != 0 {
            let v = self.mmd(regs, MMD_AN, AN_10GBT, None)?;
            let v = v & !AN_ADV_2500 | if pedidas & velocidades::G2_5 != 0 { AN_ADV_2500 } else { 0 };
            self.mmd(regs, MMD_AN, AN_10GBT, Some(v))?;
        }
        self.cambiar(regs, BMCR, BMCR_APAGADO, BMCR_AN | BMCR_REINICIAR_AN)
    }

    /// Atender las pausas del otro extremo y mandar las propias, anunciando
    /// aquí las dos (802.3, anexo 28B).
    pub fn pausas(&self, regs: &Regs) -> (bool, bool) {
        match self.leer(regs, ANLPAR) {
            Ok(p) => (p & (ANAR_PAUSA | ANAR_PAUSA_ASIM) != 0, p & ANAR_PAUSA != 0),
            Err(_) => (false, false),
        }
    }

    /// Lo que se ve del PHY, en una línea.
    pub fn describir(&self, regs: &Regs) -> String {
        let r = |n| self.leer(regs, n).map(|v| format!("{:04x}", v)).unwrap_or_else(|_| String::from("????"));
        format!(
            "PHY {} id {}{}: BMCR {} BMSR {} ANAR {} ANLPAR {} GTCR {} GTSR {}",
            self.direccion,
            r(ID1),
            r(ID2),
            r(BMCR),
            r(BMSR),
            r(ANAR),
            r(ANLPAR),
            r(GTCR),
            r(GTSR)
        )
    }
}
