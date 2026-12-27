//! Lo que el chip trae grabado, como lo cuenta el firmware de 22000 en adelante:
//! su dirección, qué bandas y qué generaciones de wifi tiene habilitadas, cuántas
//! antenas y qué canales. La lectura cruda de 7000 a 9000 está en `viejo::nvm`.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::Mac;
use intel_wifi::{Arma, en8, en16, en32};

use crate::chip::Chip;

#[derive(Clone, Debug, Default)]
pub struct Nvm {
    pub mac: Mac,
    pub version: u16,
    pub g2: bool,
    pub g5: bool,
    pub n: bool,
    pub ac: bool,
    pub ax: bool,
    /// De fábrica usa un solo flujo aunque tenga dos antenas.
    pub un_flujo: bool,
    pub tx: u8,
    pub rx: u8,
    /// El firmware lleva la regla del país.
    pub lar: bool,
    /// Las marcas de cada canal, en el orden de `region`.
    pub canales: Vec<u32>,
}

pub fn sirve(m: &Mac) -> bool {
    m[0] & 1 == 0 && *m != [0; 6]
}

impl Chip {
    /// `NVM_GET_INFO`.
    pub fn leer_nvm(&mut self) -> Result<Nvm, Fallo> {
        let r = self.orden(0x0c, 0x02, Arma::nueva().w(0))?;
        let version = self.u.version_aviso(0x0c, 0x02, 3);
        if r.len() < if version >= 4 { 28 } else { 24 } {
            return Err(Fallo::protocolo(format!("NVM_GET_INFO contestó {} bytes (versión {})", r.len(), version)));
        }
        if en32(&r, 0) & 1 != 0 {
            self.diario.avisar("la memoria de fábrica (OTP) está vacía");
        }
        let sku = en32(&r, 8);
        let canales = if version >= 4 {
            let n = (en32(&r, 24) as usize).min((r.len() - 28) / 4);
            (0..n).map(|i| en32(&r, 28 + 4 * i)).collect()
        } else {
            let n = 51.min((r.len() - 24) / 2);
            (0..n).map(|i| u32::from(en16(&r, 24 + 2 * i))).collect()
        };
        Ok(Nvm {
            mac: self.mac_de_registros()?,
            version: en16(&r, 4),
            g2: sku & 1 != 0,
            g5: sku & 2 != 0,
            n: sku & 4 != 0,
            ac: sku & 8 != 0,
            ax: sku & 0x10 != 0,
            un_flujo: sku & 0x20 != 0,
            tx: en8(&r, 12) & 0xf,
            rx: en8(&r, 16) & 0xf,
            lar: en32(&r, 20) != 0,
            canales,
        })
    }

    /// La dirección que el chip publica en sus registros: la de la placa (en los
    /// integrados) y, si no vale, la grabada.
    pub fn mac_de_registros(&mut self) -> Result<Mac, Fallo> {
        let base = self.m.mac_en_csr.ok_or_else(|| Fallo::protocolo("este chip no publica su dirección en registros"))? as usize;
        let r = self.t.registros();
        let leer = |a: usize, b: usize| -> Mac {
            let (x, y) = (r.leer32(a).to_be_bytes(), r.leer32(b).to_le_bytes());
            [x[0], x[1], x[2], x[3], y[1], y[0]]
        };
        let placa = leer(base + 8, base + 0xc);
        let grabada = leer(base, base + 4);
        [placa, grabada]
            .into_iter()
            .find(sirve)
            .ok_or_else(|| Fallo::protocolo(format!("el chip no tiene una dirección que valga (placa {:02x?}, grabada {:02x?})", placa, grabada)))
    }
}
