//! La memoria del firmware de los enrutadores: aquí solo se lee, para saber qué
//! versión tienen.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::hilo;
use biblioteca::tiempo::monotonico;
use controlador::{Causa, Fallo};

use crate::control::pasados_ms;
use crate::dominio::Dominio;
use crate::registros::tipo;
use crate::topologia::Ad;

/// Dónde está la versión en las NVM de Intel, y en las de ASMedia con su fecha.
const INTEL_VERSION: u32 = 0x08;
const ASMEDIA_VERSION: u32 = 0x28;
const ASMEDIA_FECHA: u32 = 0x1C;

/// El buzón de la memoria en el adaptador NHI de un Thunderbolt.
mod buzon {
    pub const BASE: u32 = 0x3E;
    pub const DATOS: u32 = BASE + 1;
    pub const PEDIDO: u32 = BASE + 17;
    pub const PEDIDO_LEER: u32 = 2 << 28;
    pub const PEDIDO_PENDIENTE: u32 = 1;
    pub const RESPUESTA: u32 = BASE + 18;
}

fn palabra(b: &[u8]) -> u32 {
    let mut v = [0; 4];
    for (d, o) in v.iter_mut().zip(b) {
        *d = *o;
    }
    u32::from_le_bytes(v)
}

/// Mayor y menor de una NVM de Intel, de enrutador o de retimer.
pub(crate) fn version_intel(v: u32) -> (u32, u32) {
    (v >> 16 & 0xFF, v >> 8 & 0xFF)
}

/// ASMedia escribe sus tres bytes al revés.
fn version_asmedia(v: u32) -> u32 {
    (v & 0xFF) << 16 | v & 0xFF00 | v >> 16 & 0xFF
}

impl Dominio {
    /// La versión del firmware de un enrutador. Si no se puede saber, queda en
    /// el diario y nada más: no hace falta para usarlo.
    pub(crate) fn leer_nvm(&mut self, e: u32) {
        match self.version_nvm(e) {
            Ok(v) => {
                if let Ok(x) = self.topo.enr_mut(e) {
                    x.nvm = v;
                }
            }
            Err(f) => self.anotar(format!("sin la versión de la NVM del enrutador {}: {}", e, f)),
        }
    }

    fn version_nvm(&mut self, e: u32) -> Result<Option<(u32, u32)>, Fallo> {
        let x = self.topo.enr(e)?;
        let (fabricante, usb4, raiz, generacion) = (x.fabricante, x.es_usb4(), x.ruta == 0, x.generacion);
        match fabricante {
            0x8086 | 0x8087 if usb4 => Ok(Some(version_intel(palabra(&self.nvm_usb4(e, INTEL_VERSION, 4)?)))),
            0x8086 if generacion == 3 || (raiz && generacion == 2) => {
                // La del equipo la atiende su firmware, si está corriendo.
                if raiz && self.firmware.is_none() {
                    return Ok(None);
                }
                Ok(Some(version_intel(palabra(&self.nvm_tbt(e, INTEL_VERSION, 4)?))))
            }
            0x174C if usb4 => {
                let version = version_asmedia(palabra(&self.nvm_usb4(e, ASMEDIA_VERSION, 4)?));
                Ok(Some((version, version_asmedia(palabra(&self.nvm_usb4(e, ASMEDIA_FECHA, 4)?)))))
            }
            _ => Ok(None),
        }
    }

    /// Lee la NVM de un Thunderbolt por el buzón de su adaptador NHI, que
    /// contesta el firmware y tarda más que un enrutador.
    pub(crate) fn nvm_tbt(&mut self, e: u32, desde: u32, largo: usize) -> Result<Vec<u8>, Fallo> {
        let antes = (self.control.plazo_ms, self.control.secuencia);
        (self.control.plazo_ms, self.control.secuencia) = (1500, 1);
        let r = self.buzon_puerto(e).and_then(|a| self.leer_memoria(desde, largo, |d, palabra, n| d.buzon_bloque(a, palabra, n)));
        (self.control.plazo_ms, self.control.secuencia) = antes;
        r
    }

    fn buzon_puerto(&mut self, e: u32) -> Result<Ad, Fallo> {
        let ultimo = self.topo.enr(e)?.ultimo();
        for p in [3u8, 5, 7] {
            let a = Ad { e, p };
            if p <= ultimo && self.ad1(a, 2).is_ok_and(|v| v & 0x00FF_FFFF == tipo::NHI) {
                return Ok(a);
            }
        }
        Err(Fallo::no_soportado("la memoria de un enrutador sin adaptador NHI"))
    }

    fn buzon_bloque(&mut self, a: Ad, palabra: u32, n: usize) -> Result<Vec<u32>, Fallo> {
        let cuantas = if n < crate::operaciones::DATOS { (n as u32) << 24 } else { 0 };
        let pedido = buzon::PEDIDO_LEER | cuantas | (palabra << 2 & 0x00FF_FFFC) | buzon::PEDIDO_PENDIENTE;
        self.escribir_ad(a, buzon::PEDIDO, &[pedido])?;
        let inicio = monotonico();
        loop {
            match self.ad1(a, buzon::PEDIDO) {
                Ok(v) if v & buzon::PEDIDO_PENDIENTE == 0 => break,
                Err(f) if f.causa != Causa::PlazoVencido => return Err(f),
                _ => {}
            }
            if pasados_ms(inicio) >= 5000 {
                return Err(Fallo::plazo("el buzón de la NVM"));
            }
            hilo::dormir_ns(75_000);
        }
        match self.ad1(a, buzon::RESPUESTA)? & 0xF {
            0 => {}
            n => return Err(Fallo::nuevo(Causa::Rechazado, format!("el buzón de la NVM dio el estado {}", n))),
        }
        let mut v = alloc::vec![0; n];
        self.leer_ad(a, buzon::DATOS, &mut v)?;
        Ok(v)
    }
}
