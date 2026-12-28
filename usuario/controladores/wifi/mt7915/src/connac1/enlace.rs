//! El bus por el que se habla con el chip: PCIe, o en el MT7663 también USB y
//! SDIO.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::ErrorTx;
use mediatek_wifi::mcu::Mensajero;
use mediatek_wifi::registros::Bus;

use super::regs::Mapa;
use super::sdio::Tarjeta7663;
use super::tarjeta::{DatosEnvio, Llegada, Tarjeta};
use super::usb::Llave;

pub enum Enlace {
    Pcie(Tarjeta),
    Usb(Llave),
    Sdio(Tarjeta7663),
}

/// La misma llamada en el bus que haya.
macro_rules! segun {
    ($este:expr, $t:ident => $hacer:expr) => {
        match $este {
            Enlace::Pcie($t) => $hacer,
            Enlace::Usb($t) => $hacer,
            Enlace::Sdio($t) => $hacer,
        }
    };
}

impl Enlace {
    pub fn bus(&self) -> &'static str {
        match self {
            Enlace::Pcie(_) => "PCIe",
            Enlace::Usb(_) => "USB",
            Enlace::Sdio(_) => "SDIO",
        }
    }

    pub fn mapa(&self) -> Mapa {
        match self {
            Enlace::Pcie(t) => t.mapa,
            Enlace::Usb(_) | Enlace::Sdio(_) => super::regs::MAPA_7663_USB,
        }
    }

    pub fn chip(&self) -> u16 {
        match self {
            Enlace::Pcie(t) => t.chip,
            Enlace::Usb(_) | Enlace::Sdio(_) => 0x7663,
        }
    }

    pub fn preparar(&mut self) -> Result<(), Fallo> {
        segun!(self, t => t.preparar())
    }

    /// El firmware volvió a su ROM: lo que haya que rehacer antes de cargarlo.
    pub fn tras_reinicio(&mut self) -> Result<(), Fallo> {
        match self {
            Enlace::Usb(t) => t.tras_reinicio(),
            Enlace::Pcie(_) | Enlace::Sdio(_) => Ok(()),
        }
    }

    pub fn firmware_listo(&mut self) -> Result<(), Fallo> {
        segun!(self, t => t.firmware_listo())
    }

    pub fn transmitir(&mut self, txd: &[u32; 8], trama: &[u8], datos: &DatosEnvio) -> Result<(), ErrorTx> {
        segun!(self, t => t.transmitir(txd, trama, datos))
    }

    pub fn recoger(&mut self) -> Llegada {
        segun!(self, t => t.recoger())
    }

    pub fn presente(&mut self) -> bool {
        segun!(self, t => t.presente())
    }

    pub fn resumen(&self) -> String {
        segun!(self, t => t.resumen())
    }

    pub fn detener(&mut self) {
        segun!(self, t => t.detener())
    }

    pub fn dormir(&mut self) -> Vec<String> {
        segun!(self, t => t.dormir())
    }

    pub fn despertar(&mut self) -> Result<(), Fallo> {
        segun!(self, t => t.despertar())
    }
}

impl Bus for Enlace {
    fn leer(&mut self, registro: u32) -> u32 {
        segun!(self, t => t.leer(registro))
    }

    fn escribir(&mut self, registro: u32, valor: u32) {
        segun!(self, t => t.escribir(registro, valor))
    }

    fn ausente(&self) -> bool {
        segun!(self, t => Bus::ausente(t))
    }

    fn fallo(&self) -> Option<String> {
        segun!(self, t => Bus::fallo(t))
    }
}

impl Mensajero for Enlace {
    fn mandar_mcu(&mut self, mensaje: Vec<u8>, descarga: bool) -> Result<(), Fallo> {
        segun!(self, t => t.mandar_mcu(mensaje, descarga))
    }

    fn evento_mcu(&mut self, plazo_us: u64) -> Result<Option<Vec<u8>>, Fallo> {
        segun!(self, t => t.evento_mcu(plazo_us))
    }
}

/// El descriptor de 64 bytes de USB y SDIO: el de PCIe con su largo, «guardar y
/// reenviar» y el tipo de trama repetido en la novena palabra.
pub fn descriptor_largo(txd: &[u32; 8], largo: usize) -> [u8; 64] {
    let mut d = [0u32; 16];
    d[..8].copy_from_slice(txd);
    d[0] = (d[0] & !0xffff) | ((largo + 64) as u32 & 0xffff);
    if (d[1] >> 24) & 3 == 0 {
        d[1] |= 1 << 24;
    }
    d[8] = d[2] & 0x3f;
    let mut b = [0u8; 64];
    for (i, p) in d.iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&p.to_le_bytes());
    }
    b
}
