//! El buzón entre la función virtual y la física: 16 palabras compartidas y un
//! registro de control cuyos avisos se borran al leerlos.

use alloc::format;

use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};

const BUZON: usize = 0x2fc;
const MEMORIA: usize = 0x200;

const PEDIR: u32 = 0x1;
const ACUSAR: u32 = 0x2;
const PROPIO: u32 = 0x4;
const DE_LA_FISICA: u32 = 0x10;
const ACUSE: u32 = 0x20;
pub const REINICIO_EN_CURSO: u32 = 0x40;
pub const REINICIO_HECHO: u32 = 0x80;
const BORRAN_AL_LEER: u32 = 0xb0;

pub const BIEN: u32 = 0x8000_0000;
pub const MAL: u32 = 0x4000_0000;
const LISTA: u32 = 0x2000_0000;

/// Lo que se ha visto del registro y aún no se atendió.
#[derive(Default)]
pub struct Buzon {
    vistos: u32,
}

impl Buzon {
    fn leer(&mut self, r: &Registros) -> u32 {
        let x = r.leer32(BUZON);
        if x != u32::MAX {
            self.vistos |= x & BORRAN_AL_LEER;
        }
        x | self.vistos
    }

    /// Escribe el control sin perder los avisos que la lectura borra.
    fn escribir(&mut self, r: &Registros, quitar: u32, poner: u32) {
        let x = self.leer(r);
        r.escribir32(BUZON, x & !BORRAN_AL_LEER & !quitar | poner);
    }

    /// `true` si desde la última vez llegó alguno de `bits`, y lo olvida.
    pub fn visto(&mut self, r: &Registros, bits: u32) -> bool {
        let hay = self.leer(r) & bits != 0;
        self.vistos &= !bits;
        hay
    }

    /// Manda `orden` y espera la respuesta, que queda en `orden`. Devuelve si la
    /// función física la aceptó.
    pub fn pedir(&mut self, r: &Registros, orden: &mut [u32]) -> Result<bool, Fallo> {
        let n = orden.len().min(16);
        let tipo = orden.first().copied().unwrap_or(0) & 0xffff;
        if !espera::hasta(1_000_000, || {
            self.escribir(r, 0, PROPIO);
            self.leer(r) & PROPIO != 0
        }) {
            return Err(Fallo::plazo("tomar el buzón de la función física"));
        }
        // Lo anterior se pierde: se escribe encima.
        self.visto(r, DE_LA_FISICA | ACUSE);
        for (i, x) in orden.iter().take(n).enumerate() {
            r.escribir32(MEMORIA + i * 4, *x);
        }
        self.escribir(r, 0, PEDIR);
        let acusado = espera::hasta(1_000_000, || self.visto(r, ACUSE));
        self.escribir(r, PROPIO, 0);
        if !acusado {
            return Err(Fallo::plazo(&format!("que la función física acuse la orden {tipo:#x}")));
        }
        for _ in 0..4 {
            if !espera::hasta(1_000_000, || self.visto(r, DE_LA_FISICA)) {
                return Err(Fallo::plazo(&format!("la respuesta de la función física a la orden {tipo:#x}")));
            }
            let mut resp = [0u32; 16];
            for (i, x) in resp.iter_mut().take(n).enumerate() {
                *x = r.leer32(MEMORIA + i * 4);
            }
            self.escribir(r, 0, ACUSAR);
            // Puede llegar antes un aviso suelto de la función física.
            if resp[0] & 0xffff == tipo {
                orden[..n].copy_from_slice(&resp[..n]);
                let estado = resp[0] & !LISTA;
                return Ok(estado & MAL == 0);
            }
        }
        Err(Fallo::nuevo(Causa::Protocolo, format!("la función física no contestó a la orden {tipo:#x}")))
    }
}
