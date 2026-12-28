//! La función SDIO de los MediaTek: sus registros propios (los de la tarjeta,
//! no los del chip) y el buzón por el que se leen y escriben los del chip
//! mientras el firmware no contesta órdenes.

use alloc::boxed::Box;
use alloc::string::String;

use controlador::buses::sdio::AparatoSdio;
use controlador::{Causa, Fallo, espera};

pub const WHLPCR: u32 = 0x04;
pub const WHCR: u32 = 0x0c;
pub const WHISR: u32 = 0x10;
pub const WHIER: u32 = 0x14;
pub const WSICR: u32 = 0x24;
pub const WTDR1: u32 = 0x34;
pub const WRDR0: u32 = 0x50;
pub const H2DSM0R: u32 = 0x70;
pub const H2DSM1R: u32 = 0x74;
pub const D2HRM1R: u32 = 0x7c;

pub const WHLPCR_INT_EN_SET: u32 = 1 << 0;
pub const WHLPCR_INT_EN_CLR: u32 = 1 << 1;
/// Al escribir pide devolver el chip al firmware; al leer, «es del sistema».
pub const WHLPCR_FW_OWN_REQ_SET: u32 = 1 << 8;
pub const WHLPCR_FW_OWN_REQ_CLR: u32 = 1 << 9;
pub const WHLPCR_DRIVER_OWN: u32 = 1 << 8;
const H2D_SW_INT_READ: u32 = 1 << 16;
const H2D_SW_INT_WRITE: u32 = 1 << 17;

pub struct Funcion {
    pub a: Box<dyn AparatoSdio>,
    pub errores: u32,
    pub fallo: Option<String>,
}

impl Funcion {
    pub fn nueva(a: Box<dyn AparatoSdio>) -> Funcion {
        Funcion { a, errores: 0, fallo: None }
    }

    pub fn anotar(&mut self, f: Fallo) {
        self.errores = self.errores.saturating_add(1);
        self.fallo = Some(alloc::format!("{}", f));
    }

    /// Un registro de la tarjeta; todo unos si no se pudo.
    pub fn leer(&mut self, registro: u32) -> u32 {
        let mut b = [0u8; 4];
        match self.a.leer(registro, &mut b, false) {
            Ok(()) => u32::from_le_bytes(b),
            Err(f) => {
                self.anotar(f);
                u32::MAX
            }
        }
    }

    pub fn escribir(&mut self, registro: u32, valor: u32) {
        if let Err(f) = self.a.escribir(registro, &valor.to_le_bytes(), false) {
            self.anotar(f);
        }
    }

    pub fn sondear(&mut self, plazo_us: u64, registro: u32, mascara: u32, esperado: u32, que: &str) -> Result<(), Fallo> {
        let listo = espera::hasta(plazo_us, || {
            let v = self.leer(registro);
            (v != u32::MAX && v & mascara == esperado) || self.a.ausente()
        });
        if self.a.ausente() {
            return Err(Fallo::nuevo(Causa::Ausente, "la tarjeta se sacó"));
        }
        if listo { Ok(()) } else { Err(Fallo::plazo(que)) }
    }

    /// Una operación del buzón sobre un registro del chip: escribe `valor` o,
    /// sin él, devuelve lo leído (todo unos si falla).
    pub fn buzon(&mut self, registro: u32, valor: Option<u32>) -> u32 {
        let marca = if valor.is_some() { H2D_SW_INT_WRITE } else { H2D_SW_INT_READ };
        self.escribir(H2DSM0R, registro);
        if let Some(v) = valor {
            self.escribir(H2DSM1R, v);
        }
        self.escribir(WSICR, marca);
        if let Err(f) = self.sondear(1_000_000, WHISR, marca, marca, "el buzón de la tarjeta no contestó") {
            self.anotar(f);
            return u32::MAX;
        }
        self.escribir(WHISR, marca);
        if self.leer(H2DSM0R) != registro {
            self.anotar(Fallo::protocolo("el buzón contestó por otro registro"));
            return u32::MAX;
        }
        if valor.is_some() { 0 } else { self.leer(D2HRM1R) }
    }
}
