//! La memoria de fábrica de 7000 a 9000: el firmware la entrega cruda, por
//! secciones, y aquí se entiende.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::Mac;
use intel_wifi::{Arma, Familia, en16, en32};

use crate::chip::Chip;
use crate::modelos::FormaNvm;
use crate::nvm::{Nvm, sirve};

mod seccion {
    pub const PROGRAMA: u16 = 1;
    pub const REGION: u16 = 3;
    pub const REGION_SDP: u16 = 8;
    pub const DIRECCION: u16 = 11;
    pub const RADIO: u16 = 12;
}

/// Los que se piden de una vez.
const TROZO: u16 = 2048;
/// Los canales que trae cada forma.
const CANALES: usize = 39;
const CANALES_EXTENDIDA: usize = 51;
/// Las marcas de 40, 80 y 160 MHz de un canal.
const ANCHOS: u32 = 7 << 9;
/// La que traen los 8000 sin dirección propia.
const DE_MENTIRA: Mac = [0x02, 0xcc, 0xaa, 0xff, 0xee, 0x00];
/// Los periféricos donde el chip deja su dirección.
const WFMP_MAC: [u32; 2] = [0xa0_3080, 0xa0_3084];

impl Chip {
    pub fn leer_nvm_vieja(&mut self) -> Result<Nvm, Fallo> {
        let forma = self.m.nvm;
        let extendida = forma == FormaNvm::Extendida;
        let falta = |que: &str| Fallo::protocolo(format!("la memoria de fábrica no trae la sección {}", que));
        let sw = self.leer_seccion(seccion::PROGRAMA)?.ok_or_else(|| falta("principal"))?;
        // Todo se cuenta en palabras de 16 bits.
        let palabra = |d: &[u8], n: usize| en16(d, 2 * n);
        let marcas = |d: &[u8], desde: usize, n: usize| -> Vec<u32> { (0..n).map(|i| u32::from(en16(d, 2 * (desde + i)))).collect() };

        let (version, sku, tx, rx, lar, mut canales) = if extendida {
            let radio = self.leer_seccion(seccion::RADIO)?.ok_or_else(|| falta("de la radio"))?;
            let region = self.leer_seccion(seccion::REGION)?.ok_or_else(|| falta("de la región"))?;
            let version = en32(&sw, 0);
            let en = if version < 0xe39 { 0x4c7 } else { 0x507 };
            let antenas = en32(&radio, 0);
            (version as u16, en32(&radio, 4), (antenas >> 24 & 0xf) as u8, (antenas >> 28 & 0xf) as u8, palabra(&region, en) & 7 != 0, marcas(&region, 0, CANALES_EXTENDIDA))
        } else {
            let canales = if forma == FormaNvm::Sdp {
                let region = self.leer_seccion(seccion::REGION_SDP)?.ok_or_else(|| falta("de la región"))?;
                marcas(&region, 0, CANALES)
            } else {
                marcas(&sw, 0x20, CANALES)
            };
            (palabra(&sw, 0), u32::from(palabra(&sw, 2)), 0, 0, true, canales)
        };

        let mac = match self.m.mac.familia {
            Familia::S7000 => {
                let hw = self.leer_seccion(u16::from(self.m.seccion_hw))?.ok_or_else(|| falta("del chip"))?;
                // Algunas tarjetas de socios no pasan de 20 MHz en 5 GHz.
                let socio = u16::from_be_bytes(palabra(&hw, 0x0a).to_le_bytes());
                if matches!((socio & 0x1e) >> 1, 5 | 9) {
                    canales.iter_mut().skip(14).for_each(|c| *c &= !ANCHOS);
                }
                // Los bytes van cambiados de a pares.
                let par = |n: usize| palabra(&hw, 0x15 + n).to_be_bytes();
                let (a, b, c) = (par(0), par(1), par(2));
                [a[0], a[1], b[0], b[1], c[0], c[1]]
            }
            Familia::S8000 => self.mac_de_8000()?,
            _ => self.mac_de_registros()?,
        };
        if !sirve(&mac) {
            return Err(Fallo::protocolo(format!("la memoria de fábrica no trae una dirección que valga ({:02x?})", mac)));
        }
        let n = sku & 4 != 0;
        Ok(Nvm { mac, version, g2: sku & 1 != 0, g5: sku & 2 != 0, n, ac: n && sku & 8 != 0, ax: false, un_flujo: sku & 0x20 != 0, tx, rx, lar, canales })
    }

    fn mac_de_8000(&mut self) -> Result<Mac, Fallo> {
        if let Some(d) = self.leer_seccion(seccion::DIRECCION)?
            && let Some(m) = d.get(2..8)
        {
            let m = [m[0], m[1], m[2], m[3], m[4], m[5]];
            if sirve(&m) && m != DE_MENTIRA {
                return Ok(m);
            }
            self.diario.anotar(format!("la dirección escrita sobre la de fábrica no vale ({:02x?})", m));
        }
        let (a, b) = (self.t.leer_prph(WFMP_MAC[0])?.to_be_bytes(), self.t.leer_prph(WFMP_MAC[1])?.to_le_bytes());
        Ok([a[0], a[1], a[2], a[3], b[1], b[0]])
    }

    /// `NVM_ACCESS`: una sección entera; `None` si no está.
    fn leer_seccion(&mut self, cual: u16) -> Result<Option<Vec<u8>>, Fallo> {
        let tope = if self.m.mac.familia == Familia::S7000 { 16 * 1024 } else { 32 * 1024 };
        let mut todo = Vec::new();
        while todo.len() < tope {
            let en = todo.len() as u16;
            let r = self.orden(0, 0x88, Arma::nueva().b(0).b(0).h(cual).h(en).h(TROZO))?;
            let (desde, largo, estado) = (en16(&r, 0), en16(&r, 2), en16(&r, 6));
            if r.len() < 8 {
                return Err(Fallo::protocolo(format!("NVM_ACCESS contestó {} bytes", r.len())));
            }
            if estado != 0 {
                // Pasarse del final es como termina una que mide justo un trozo.
                return Ok((en != 0).then_some(todo));
            }
            let datos = r.get(8..8 + usize::from(largo)).filter(|_| desde == en && largo <= TROZO);
            let Some(datos) = datos else {
                return Err(Fallo::protocolo(format!("NVM_ACCESS dio {} bytes desde {} al pedir la sección {} desde {}", largo, desde, cual, en)));
            };
            todo.extend_from_slice(datos);
            if largo < TROZO {
                break;
            }
        }
        Ok(Some(todo))
    }
}
