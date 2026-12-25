//! El PHY de cobre: las ayudas con que cada versión escribe sus ajustes y la
//! autonegociación.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::espera;
use controlador::familias::red::{Negociar, velocidades};

use crate::firmware::Programa;
use crate::hw::Hw;
use crate::version::Mdio;

pub const BMCR: u16 = 0;
pub const BMSR: u16 = 1;
pub const ANAR: u16 = 4;
pub const ANLPAR: u16 = 5;
pub const GBCR: u16 = 9;
const BMCR_COMPLETO: u16 = 1 << 8;
const BMCR_REINICIAR_AN: u16 = 1 << 9;
const BMCR_APAGADO: u16 = 1 << 11;
const BMCR_AUTONEG: u16 = 1 << 12;
const BMCR_100: u16 = 1 << 13;
const BMCR_REINICIO: u16 = 1 << 15;
/// Anuncio de 2,5/5/10 Gbit/s y estado, en el OCP de los PHY internos.
const MULTIGIGA_ANUNCIO: u16 = 0xa5d4;
/// Velocidad y dúplex resueltos por un PHY interno multigigabit.
const PHYSR_OCP: u16 = 0xa434;

/// El PHY durante su ajuste.
pub struct Phy<'a> {
    pub hw: &'a Hw,
    pub firmware: Option<&'a Programa>,
    pub notas: &'a mut Vec<String>,
}

impl Phy<'_> {
    pub fn escribir(&mut self, reg: u16, valor: u16) {
        self.hw.phy_escribir(reg, valor);
    }

    pub fn leer(&mut self, reg: u16) -> u16 {
        self.hw.phy_leer(reg)
    }

    pub fn cambiar(&mut self, reg: u16, quitar: u16, poner: u16) {
        let v = self.leer(reg);
        self.escribir(reg, (v & !quitar) | poner);
    }

    /// Cambia bits de un registro de la página `pagina` y vuelve a la 0.
    pub fn pagina(&mut self, pagina: u16, reg: u16, quitar: u16, poner: u16) {
        self.escribir(0x1f, pagina);
        self.cambiar(reg, quitar, poner);
        self.escribir(0x1f, 0);
    }

    pub fn escribir_pagina(&mut self, pagina: u16, reg: u16, valor: u16) {
        self.escribir(0x1f, pagina);
        self.escribir(reg, valor);
        self.escribir(0x1f, 0);
    }

    pub fn leer_pagina(&mut self, pagina: u16, reg: u16) -> u16 {
        self.escribir(0x1f, pagina);
        let v = self.leer(reg);
        self.escribir(0x1f, 0);
        v
    }

    /// Una serie de escrituras `(registro, valor)`.
    pub fn serie(&mut self, serie: &[(u16, u16)]) {
        for &(reg, valor) in serie {
            self.escribir(reg, valor);
        }
    }

    /// Parámetro extendido del 8168d: página 7, registro 0x1e.
    pub fn extendida(&mut self, ext: u16, reg: u16, quitar: u16, poner: u16) {
        self.escribir(0x1f, 7);
        self.escribir(0x1e, ext);
        self.cambiar(reg, quitar, poner);
        self.escribir(0x1f, 0);
    }

    /// Parámetro de los 8168d/e/f: página 5, dirección en 5, dato en 6.
    pub fn parametro_d(&mut self, dir: u16, quitar: u16, poner: u16) {
        self.escribir(0x1f, 5);
        self.escribir(0x05, dir);
        self.cambiar(0x06, quitar, poner);
        self.escribir(0x1f, 0);
    }

    /// Parámetro de los 8168g en adelante: página 0xa43, 0x13 y 0x14.
    pub fn parametro_g(&mut self, dir: u16, quitar: u16, poner: u16) {
        self.escribir(0x1f, 0x0a43);
        self.escribir(0x13, dir);
        self.cambiar(0x14, quitar, poner);
        self.escribir(0x1f, 0);
    }

    /// Parámetro de los 8125 en adelante, directo en el OCP.
    pub fn parametro_125(&mut self, dir: u16, quitar: u16, poner: u16) {
        self.hw.ocp_phy_escribir(0xb87c, dir);
        let v = self.hw.ocp_phy_leer(0xb87e);
        self.hw.ocp_phy_escribir(0xb87e, (v & !quitar) | poner);
    }

    /// El lugar del ajuste donde va el firmware. Sin él se sigue: queda dicho.
    pub fn aplicar_firmware(&mut self) {
        match self.firmware {
            Some(p) => {
                if !p.aplicar(self.hw) {
                    self.notas.push(format!("el firmware {} no terminó: se cortó por el tope de pasos", p.nombre));
                }
                // Puede quedar un reinicio del PHY en curso.
                espera::hasta(600_000, || self.hw.phy_leer(BMCR) & BMCR_REINICIO == 0);
            }
            None => self.notas.push(String::from("ajuste del PHY sin firmware")),
        }
    }
}

/// Reinicia el PHY y lo deja encendido.
pub fn reiniciar(hw: &Hw) -> bool {
    hw.phy_escribir(0x1f, 0);
    let v = hw.phy_leer(BMCR) & !BMCR_APAGADO;
    hw.phy_escribir(BMCR, v | BMCR_REINICIO);
    espera::hasta(600_000, || hw.phy_leer(BMCR) & BMCR_REINICIO == 0)
}

/// Lo que anuncia o fuerza según lo pedido. `admite`: bits de `velocidades`.
pub fn negociar(hw: &Hw, admite: u32, como: Negociar) {
    use velocidades::{G1, G10, G2_5, G5, M10, M100};
    let (anunciar, fijo) = match como {
        Negociar::Todo => (admite, None),
        Negociar::Solo(v) => (admite & v, None),
        Negociar::Fijo(mbit, completo) if mbit <= 100 => (0, Some((mbit, completo))),
        // Por encima de 100 el enlace exige negociar: se anuncia solo esa.
        Negociar::Fijo(mbit, _) => (
            admite
                & match mbit {
                    1000 => G1,
                    2500 => G2_5,
                    5000 => G5,
                    10000 => G10,
                    _ => 0,
                },
            None,
        ),
    };
    hw.phy_escribir(0x1f, 0);
    if let Some((mbit, completo)) = fijo {
        let v = if mbit == 100 { BMCR_100 } else { 0 } | if completo { BMCR_COMPLETO } else { 0 };
        hw.phy_escribir(BMCR, v);
        return;
    }
    // Selector 802.3 y pausa simétrica.
    let mut anar = 0x0001 | 0x0400;
    if anunciar & M10 != 0 {
        anar |= 0x0060;
    }
    if anunciar & M100 != 0 {
        anar |= 0x0180;
    }
    hw.phy_escribir(ANAR, anar);
    if admite & G1 != 0 {
        hw.phy_escribir(GBCR, if anunciar & G1 != 0 { 0x0200 } else { 0 });
    }
    if admite & (G2_5 | G5 | G10) != 0 && hw.version.mdio == Mdio::Ocp {
        let mut v = hw.ocp_phy_leer(MULTIGIGA_ANUNCIO) & !(0x0080 | 0x0100 | 0x1000);
        for (bit, anuncio) in [(G2_5, 0x0080), (G5, 0x0100), (G10, 0x1000)] {
            if anunciar & bit != 0 {
                v |= anuncio;
            }
        }
        hw.ocp_phy_escribir(MULTIGIGA_ANUNCIO, v);
    }
    hw.phy_escribir(BMCR, BMCR_AUTONEG | BMCR_REINICIAR_AN);
}

/// Velocidad en Mbit/s y dúplex completo según el PHY multigigabit.
pub fn resuelto_multigiga(hw: &Hw) -> (u32, bool) {
    let v = hw.ocp_phy_leer(PHYSR_OCP);
    let velocidad = match v & 0x0630 {
        0x0000 => 10,
        0x0010 => 100,
        0x0020 => 1000,
        0x0200 => 10000,
        0x0210 => 2500,
        0x0220 => 5000,
        _ => 0,
    };
    (velocidad, v & 0x0008 != 0)
}
