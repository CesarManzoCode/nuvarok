//! El ruido de fondo: se le pide al microcódigo una muestra del indicador de
//! señal con el canal en silencio, una por segundo, y cada ocho se promedian.

use super::FisicaG;
use crate::d11::{D11, MACCMD};

/// Dónde deja el microcódigo las cuatro lecturas de una muestra.
const MUESTRA: [u16; 2] = [0x0088, 0x008A];
/// La orden de la MAC que pide la muestra.
const PEDIR: u32 = 0x0000_0010;
/// Una lectura que sigue sin hacerse.
const SIN_HACER: u8 = 0x7F;
const MUESTRAS: u8 = 8;

#[derive(Default)]
pub(super) struct Ruido {
    pedida: bool,
    suma: i32,
    cuantas: u8,
    /// dBm; 0 si todavía no se sabe.
    pub dbm: i8,
}

impl FisicaG {
    /// Recoge la muestra pedida el segundo anterior y pide la siguiente.
    pub(super) fn muestrear_ruido(&mut self, d: &D11) {
        if self.ruido.pedida {
            let [a, b] = MUESTRA.map(|m| d.leer_compartida(m).to_le_bytes());
            let lecturas = [a[0], a[1], b[0], b[1]];
            if lecturas.iter().all(|&v| v != SIN_HACER) {
                for v in lecturas {
                    let i = usize::from(v).min(self.senales.tabla.len() - 1);
                    self.ruido.suma += i32::from(self.senales.tabla.get(i).copied().unwrap_or(0));
                }
                self.ruido.cuantas += 1;
            }
            if self.ruido.cuantas >= MUESTRAS {
                let mut dbm = (self.ruido.suma / 32 * 125 + 64) / 128;
                let ajuste = (d.leer_compartida(0x040C) / 128) & 0x1F;
                dbm += if ajuste >= 8 { 2 } else { -25 };
                dbm -= if ajuste == 8 { 72 } else { 48 };
                self.ruido.dbm = dbm.clamp(-128, 0) as i8;
                self.ruido.suma = 0;
                self.ruido.cuantas = 0;
            }
        }
        for m in MUESTRA {
            d.escribir_compartida(m, u16::from_le_bytes([SIN_HACER; 2]));
        }
        let orden = d.r32(MACCMD);
        d.w32(MACCMD, orden | PEDIR);
        self.ruido.pedida = true;
    }

    pub fn ruido(&self) -> i8 {
        self.ruido.dbm
    }
}
