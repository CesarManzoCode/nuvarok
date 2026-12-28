//! El canal como lo entiende el chip y la parte del MAC al sintonizarlo.

use alloc::format;

use controlador::fallo::{Causa, Fallo};
use controlador::familias::wifi::{Ancho, Banda, Canal, numero_de};

use crate::equipo::Equipo;
use crate::potencia::Emision;
use crate::reg;

/// Posición del primario dentro del ancho, como la numera el chip.
pub const SUB_NINGUNO: u8 = 0;
pub const SUB_ARRIBA: u8 = 1;
pub const SUB_ABAJO: u8 = 2;
pub const SUB_MAS_ARRIBA: u8 = 3;
pub const SUB_MAS_ABAJO: u8 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sintonia {
    pub g5: bool,
    /// Número del canal central de todo el ancho.
    pub central: u8,
    pub primario: u8,
    /// 0 para 20, 1 para 40 y 2 para 80 MHz.
    pub ancho: u8,
    pub sub: u8,
}

impl Sintonia {
    pub fn de(c: &Canal, con_5ghz: bool) -> Result<Sintonia, Fallo> {
        let mal = || Fallo::nuevo(Causa::NoSoportado, format!("el canal {} no lo maneja este chip", c.texto()));
        let ancho = match c.ancho {
            Ancho::M20SinHt | Ancho::M20 => 0,
            Ancho::M40 => 1,
            Ancho::M80 => 2,
            _ => return Err(mal()),
        };
        let g5 = match c.banda {
            Banda::G2 => false,
            Banda::G5 if con_5ghz => true,
            _ => return Err(mal()),
        };
        let primario = numero_de(c.primario).ok_or_else(mal)?;
        let central = if ancho == 0 { primario } else { numero_de(c.centro).ok_or_else(mal)? };
        let arriba = c.primario > c.centro;
        let pegado = c.primario.abs_diff(c.centro) == 10;
        let sub = match ancho {
            0 => SUB_NINGUNO,
            1 if arriba => SUB_ARRIBA,
            1 => SUB_ABAJO,
            _ => match (arriba, pegado) {
                (true, true) => SUB_ARRIBA,
                (true, false) => SUB_MAS_ARRIBA,
                (false, true) => SUB_ABAJO,
                (false, false) => SUB_MAS_ABAJO,
            },
        };
        Ok(Sintonia { g5, central, primario, ancho, sub })
    }

    /// Lo que necesita el cálculo de potencias.
    pub fn emision(&self, norma: u8) -> Emision {
        let centro40 = match self.ancho {
            2 if self.sub == SUB_ARRIBA || self.sub == SUB_MAS_ARRIBA => self.central.saturating_add(4),
            2 => self.central.saturating_sub(4),
            _ => self.central,
        };
        Emision { g5: self.g5, ancho: self.ancho, centros: [self.primario, centro40, self.central], norma }
    }
}

/// El MAC: subcanales, ancho y relojes.
pub fn del_mac(e: &mut Equipo, s: &Sintonia) -> Result<(), Fallo> {
    let es_3081 = e.es_3081();
    let sub40 = match (s.ancho, s.sub) {
        (2, SUB_ARRIBA | SUB_MAS_ARRIBA) => 9,
        (2, _) => 10,
        _ => 0,
    };
    let r = &mut e.regs;
    r.e8(reg::DATA_SC, s.sub | (sub40 << 4));
    let modo = match s.ancho {
        2 => reg::RFMOD_80M,
        1 => reg::RFMOD_40M,
        _ => 0,
    };
    let v = r.l32(reg::WMAC_TRXPTCL_CTL);
    r.e32(reg::WMAC_TRXPTCL_CTL, (v & !reg::RFMOD) | modo);
    if es_3081 {
        r.quitar32(reg::AFE_CTRL1, reg::MAC_CLK_SEL);
        r.e8(reg::USTIME_TSF, 80);
        r.e8(reg::USTIME_EDCA, 80);
        r.quitar8(reg::CCK_CHECK, reg::CHECK_CCK_EN);
        if s.g5 {
            r.poner8(reg::CCK_CHECK, reg::CHECK_CCK_EN);
        }
    }
    r.comprobar("el canal en el MAC")
}
