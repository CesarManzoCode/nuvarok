//! El enlace, que maneja el firmware: leerlo y pedirle otro.

use controlador::familias::red::{EstadoEnlace, Negociar, velocidades as v};
use controlador::Fallo;

use crate::hwrm::{Hwrm, Peticion};
use crate::regs::*;

/// Bits de `support_speeds`, con su Mbit/s y el valor de velocidad fija.
const VELOCIDADES: [(u16, u32, u32, u16); 12] = [
    (0x2000, v::M10, 10, 0xffff),
    (0x2, v::M100, 100, 1),
    (0x8, v::G1, 1000, 0xa),
    (0x20, v::G2_5, 2500, 0x19),
    (0x40, v::G10, 10_000, 0x64),
    (0x80, v::G20, 20_000, 0),
    (0x100, v::G25, 25_000, 0xfa),
    (0x200, v::G40, 40_000, 0x190),
    (0x400, v::G50, 50_000, 0x1f4),
    (0x800, v::G100, 100_000, 0x3e8),
    // Bits de medio dúplex: solo para anunciar.
    (0x1, v::M100, 0, 0),
    (0x4, v::G1, 0, 0),
];

/// Bits de `support_speeds2` (tarjetas con velocidades PAM4).
const VELOCIDADES2: [(u16, u32); 6] =
    [(0x1, v::G1), (0x2, v::G10), (0x4, v::G25), (0x8, v::G40), (0x50, v::G50), (0x4a0, v::G100)];

#[derive(Clone, Copy, Default)]
pub struct Puerto {
    pub estado: EstadoEnlace,
    pub velocidades: u32,
    /// Las velocidades se piden por los campos nuevos, que no están.
    solo_nuevas: bool,
}

impl Puerto {
    pub fn leer(&mut self, h: &mut Hwrm) -> Result<EstadoEnlace, Fallo> {
        let r = h.enviar(Peticion::nueva(PORT_PHY_QCFG, 24))?;
        let arriba = r.u8(8) == 2;
        let soportadas = r.u16(14);
        let nuevas = r.u16(96);
        self.velocidades = VELOCIDADES.iter().filter(|x| soportadas & x.0 != 0).fold(0, |a, x| a | x.1);
        self.solo_nuevas = soportadas == 0 && nuevas != 0;
        if self.solo_nuevas {
            self.velocidades = VELOCIDADES2.iter().filter(|x| nuevas & x.0 != 0).fold(0, |a, x| a | x.1);
        }
        for (bit, velocidad) in [(0x100, v::G200), (0x200, v::G400), (0x800, v::G200), (0x1000, v::G400)] {
            if nuevas & bit != 0 {
                self.velocidades |= velocidad;
            }
        }
        self.estado = EstadoEnlace {
            arriba,
            velocidad: if arriba { u32::from(r.u16(10)) * 100 } else { 0 },
            duplex: match (arriba, r.u8(54)) {
                (false, _) => 0,
                (true, 1) => 2,
                (true, _) => 1,
            },
        };
        Ok(self.estado)
    }

    pub fn negociar(&self, h: &mut Hwrm, como: Negociar) -> Result<(), Fallo> {
        // Longitud 64: reiniciar la autonegociación o forzar.
        let mut p = Peticion::nueva(PORT_PHY_CFG, 64);
        match como {
            Negociar::Todo => {
                p.u32(16, 8).u32(20, 1 | 4).u8(28, 1).u8(30, 7);
            }
            Negociar::Solo(pedidas) => {
                let mascara = VELOCIDADES.iter().filter(|x| pedidas & x.1 != 0).fold(0, |a, x| a | x.0);
                if self.solo_nuevas || pedidas & !self.velocidades != 0 || mascara == 0 {
                    return Err(Fallo::no_soportado("anunciar solo esas velocidades"));
                }
                p.u32(16, 8).u32(20, 1 | 4 | 0x10).u8(28, 4).u8(30, 7).u16(34, mascara);
            }
            Negociar::Fijo(mbit, completo) => {
                let valor = VELOCIDADES.iter().find(|x| x.2 == mbit && self.velocidades & x.1 != 0).map_or(0, |x| x.3);
                if self.solo_nuevas || !completo || valor == 0 {
                    return Err(Fallo::no_soportado("fijar esa velocidad"));
                }
                p.u32(16, 4).u16(26, valor);
            }
        }
        h.enviar(p)?;
        Ok(())
    }
}
