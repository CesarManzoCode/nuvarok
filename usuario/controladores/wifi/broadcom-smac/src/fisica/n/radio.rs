//! La radio 2056: su encendido, su apagado y el cambio de canal. Cada uno de
//! sus bancos (sintetizador, dos de envío y dos de recepción) va en los bits
//! altos de la dirección del registro.

use controlador::{Fallo, espera};

use super::{FisicaN, GPLL, GPLL_2, HEREDADA, SALIDA_DE_CRISTAL, tablas};
use crate::d11::D11;

pub const SIN: u16 = 0x0000;
pub const ENVIO: [u16; 2] = [0x2000, 0x3000];
pub const RECEPCION: [u16; 2] = [0x6000, 0x7000];

/// El control de la radio desde la capa física.
const CONTROL_DE_RADIO: u16 = 0x78;

/// Registros del sintetizador que cambian con el canal, en el orden de la
/// tabla de canales.
const DEL_CANAL: [u16; 17] = [
    0x56, 0x57, 0x46, 0x51, 0x50, 0x4B, 0x4C, 0x4D, 0x4E, 0x4F, 0x1B, 0x1C, 0x1D, 0x70, 0x72, 0x75, 0x76,
];
/// Los de sintonía de cada recepción.
const DE_RECEPCION: [u16; 2] = [0x2D, 0x34];
/// Los de sintonía de cada envío.
const DE_ENVIO: [u16; 8] = [0x37, 0x41, 0x4D, 0x53, 0x58, 0x5E, 0x62, 0x64];

/// Encapsulado de las 43224 y 43225 fabricadas por SMIC, con otro sesgo.
const ENCAPSULADO_SMIC: u32 = 0xA;

impl FisicaN {
    pub(super) fn encender_radio(&self, d: &D11) -> Result<(), Fallo> {
        d.fis_y(CONTROL_DE_RADIO, !0x0400);
        d.fis_y(CONTROL_DE_RADIO, 0x0080);
        d.fis_o(CONTROL_DE_RADIO, !0x0080);
        d.fis_o(CONTROL_DE_RADIO, 0x0400);

        let variante = self.variante();
        let bancos: [(u16, &[(u16, u16)]); 5] = [
            (SIN, tablas::SIN[variante]),
            (ENVIO[0], tablas::ENVIO[variante]),
            (ENVIO[1], tablas::ENVIO[variante]),
            (RECEPCION[0], tablas::RECEPCION[variante]),
            (RECEPCION[1], tablas::RECEPCION[variante]),
        ];
        for (banco, valores) in bancos {
            for &(reg, v) in valores {
                d.pon_rad(banco | reg, v);
            }
        }

        d.rad_o(SIN | 0x08, 0x000B);
        d.rad_o(SIN | 0x09, 0x0002);
        d.rad_o(SIN | 0x0B, 0x0002);
        espera::pausa_us(1000);
        d.rad_y(SIN | 0x0B, !0x0002);
        let pll = if self.placa.banderas2 & (HEREDADA | SALIDA_DE_CRISTAL) != 0 { 0x00F4 } else { 0x00FC };
        d.rad_y(SIN | 0x3D, !pll);
        d.rad_y(SIN | 0x2E, !0x0001);
        if self.rev == 3 {
            self.calibrar_resistencias(d)?;
        }
        Ok(())
    }

    /// La calibración de las resistencias internas (capa de revisión 3).
    fn calibrar_resistencias(&self, d: &D11) -> Result<(), Fallo> {
        let antes = d.rad(SIN | 0x3D);
        d.pon_rad(SIN | 0x3D, antes | 0x0007);
        espera::pausa_us(10);
        d.pon_rad(SIN | 0x2C, 0x0001);
        espera::pausa_us(10);
        d.pon_rad(SIN | 0x2C, 0x0009);
        let hecha = espera::hasta(10_000, || d.rad(SIN | 0x2D) & 0x0080 != 0);
        d.pon_rad(SIN | 0x2C, 0x0001);
        d.pon_rad(SIN | 0x3D, antes);
        if !hecha {
            return Err(Fallo::protocolo("la radio 2056 no acabó la calibración de sus resistencias"));
        }
        Ok(())
    }

    pub(super) fn apagar_radio(&self, d: &D11) {
        d.fis_y(CONTROL_DE_RADIO, !0x0400);
        d.rad_y(SIN | 0x09, !0x0002);
        for banco in ENVIO {
            for reg in [0x4D, 0x53, 0x58, 0x5E, 0x64] {
                d.pon_rad(banco | reg, 0);
            }
            d.rad_y(banco | 0x62, !0x00F0);
        }
    }

    /// Sintoniza la radio y devuelve lo que la capa necesita saber del canal.
    pub(super) fn sintonizar_radio(&self, d: &D11, canal: u8) -> Result<[u16; 6], Fallo> {
        let variante = self.variante();
        let c = &tablas::CANALES[variante][usize::from(canal - 1)];
        // Banda de 2,4 GHz.
        d.rad_y(SIN | 0x08, !0x0004);

        let mut valores = c.radio.iter().map(|&v| u16::from(v));
        for reg in DEL_CANAL {
            d.pon_rad(SIN | reg, valores.next().unwrap_or(0));
        }
        for core in 0..2 {
            for reg in DE_RECEPCION {
                d.pon_rad(RECEPCION[core] | reg, valores.next().unwrap_or(0));
            }
            for reg in DE_ENVIO {
                d.pon_rad(ENVIO[core] | reg, valores.next().unwrap_or(0));
            }
        }

        // La bomba de carga del PLL y los arreglos que piden algunas placas.
        d.pon_rad(SIN | 0x49, tablas::BOMBA_2G[variante]);
        if self.placa.banderas2 & GPLL != 0 {
            d.pon_rad(SIN | 0x4B, 0x1F);
            d.pon_rad(SIN | 0x4C, 0x1F);
            d.pon_rad(SIN | 0x4E, 0x0B);
            d.pon_rad(SIN | 0x49, 0x14);
        }
        if self.placa.banderas2 & GPLL_2 != 0 {
            d.pon_rad(SIN | 0x4B, 0x1F);
            d.pon_rad(SIN | 0x4C, 0x1F);
            d.pon_rad(SIN | 0x4E, 0x0B);
            d.pon_rad(SIN | 0x49, 0x20);
        }
        if self.amplificador_interno() {
            self.sesgo_del_amplificador(d)?;
        }
        Ok(c.banda)
    }

    /// El sesgo del amplificador del chip en 2,4 GHz.
    fn sesgo_del_amplificador(&self, d: &D11) -> Result<(), Fallo> {
        let smic = matches!(d.chip.id, 0xA8D8 | 0xA8D9) && d.paquete_del_chip()? == ENCAPSULADO_SMIC;
        for banco in ENVIO {
            if self.rev >= 5 {
                let (sesgo, cascodo) = if smic { (0x2A, 0x38) } else { (0x25, 0x20) };
                for (reg, v) in [
                    (0x50, 0xCC),
                    (0x44, sesgo),
                    (0x42, sesgo),
                    (0x46, cascodo),
                    (0x41, 0x04),
                    (0x5E, 0x03),
                    (0x53, 0x77),
                    (0x64, 0x65),
                ] {
                    d.pon_rad(banco | reg, v);
                }
            } else {
                for (reg, v) in [(0x44, 0x20), (0x42, 0x20), (0x46, 0x30)] {
                    d.pon_rad(banco | reg, v);
                }
            }
            d.pon_rad(banco | 0x33, 0xEE);
        }
        Ok(())
    }
}
