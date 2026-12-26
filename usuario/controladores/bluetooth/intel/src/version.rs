//! Lo que contesta la orden 0xfc05: el formato antiguo de campos fijos o, desde
//! Solar, una lista de campos con clase y largo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_transporte::{Enlace, orden};
use controlador::Fallo;

const LEER: u16 = 0xfc05;
/// El byte de plataforma de todos.
pub const PLATAFORMA: u8 = 0x37;
/// Imágenes de los chips nuevos.
pub const CARGADOR: u8 = 1;
pub const INTERMEDIA: u8 = 2;
pub const OPERATIVA: u8 = 3;

/// Los de ROM y los de cargador antiguo.
pub struct Antigua {
    pub plataforma: u8,
    pub variante: u8,
    pub revision: u8,
    pub variante_fw: u8,
    pub revision_fw: u8,
    pub numero: u8,
    pub semana: u8,
    pub anio: u8,
    pub parche: u8,
}

#[derive(Default)]
pub struct Nueva {
    pub cnvi_top: u32,
    pub cnvr_top: u32,
    pub cnvi_bt: u32,
    pub imagen: u8,
    /// Versión mínima: número, semana y año.
    pub minima: [u8; 3],
    pub firma: u8,
    pub cce_limitado: u8,
    pub sin_direccion: bool,
    pub identificador: String,
}

impl Nueva {
    pub fn plataforma(&self) -> u8 {
        (self.cnvi_bt >> 8) as u8
    }

    pub fn variante(&self) -> u8 {
        (self.cnvi_bt >> 16) as u8 & 0x3f
    }

    /// El trozo del nombre de archivo de un `_TOP`: tipo y paso, con los bytes
    /// cambiados.
    fn parte(top: u32) -> u16 {
        let tipo = (top & 0x0fff) as u16;
        let paso = ((top >> 24) & 0x0f) as u16;
        ((tipo << 4) | paso).swap_bytes()
    }

    fn raiz(&self) -> String {
        format!("intel/ibt-{:04x}-{:04x}", Self::parte(self.cnvi_top), Self::parte(self.cnvr_top))
    }

    /// Los nombres que puede tener el archivo que toca, en orden.
    pub fn nombres(&self, extension: &str) -> Vec<String> {
        let raiz = self.raiz();
        let mut v = Vec::new();
        if self.variante() >= 0x1e {
            if self.imagen == CARGADOR {
                v.push(format!("{raiz}-iml.{extension}"));
                return v;
            }
            if !self.identificador.is_empty() {
                v.push(format!("{raiz}-{}.{extension}", self.identificador));
            }
        }
        v.push(format!("{raiz}.{extension}"));
        v
    }
}

pub enum Version {
    Antigua(Antigua),
    Nueva(Nueva),
}

fn u32_de(v: &[u8]) -> u32 {
    let mut b = [0u8; 4];
    for (d, o) in b.iter_mut().zip(v) {
        *d = *o;
    }
    u32::from_le_bytes(b)
}

fn antigua(r: &[u8]) -> Option<Antigua> {
    match *r {
        [PLATAFORMA, variante, revision, variante_fw, revision_fw, numero, semana, anio, parche] => Some(Antigua {
            plataforma: PLATAFORMA,
            variante,
            revision,
            variante_fw,
            revision_fw,
            numero,
            semana,
            anio,
            parche,
        }),
        _ => None,
    }
}

fn nueva(mut r: &[u8]) -> Result<Nueva, Fallo> {
    let mut v = Nueva::default();
    while let [clase, largo, resto @ ..] = r {
        let Some(valor) = resto.get(..usize::from(*largo)) else {
            return Err(Fallo::protocolo(format!("el campo de versión {clase:#04x} está cortado")));
        };
        let primero = valor.first().copied().unwrap_or(0);
        match *clase {
            0x10 => v.cnvi_top = u32_de(valor),
            0x11 => v.cnvr_top = u32_de(valor),
            0x12 => v.cnvi_bt = u32_de(valor),
            0x1c => v.imagen = primero,
            // Semana y año; el número lo trae el campo siguiente.
            0x1d => {
                if let [semana, anio, ..] = valor {
                    v.minima[1] = *semana;
                    v.minima[2] = *anio;
                }
            }
            0x1f => v.minima[0] = primero,
            0x2d => {
                if let Some(&[numero, semana, anio]) = valor.get(..3) {
                    v.minima = [numero, semana, anio];
                }
            }
            0x2e => v.cce_limitado = primero,
            0x2f => v.firma = primero,
            0x30 => v.sin_direccion = valor.iter().all(|&b| b == 0),
            0x50 => {
                v.identificador = valor
                    .iter()
                    .take_while(|&&b| b != 0)
                    .filter(|b| b.is_ascii_graphic() && **b != b'/')
                    .map(|&b| char::from(b))
                    .collect();
            }
            _ => {}
        }
        r = resto.get(valor.len()..).unwrap_or_default();
    }
    Ok(v)
}

pub fn leer<E: Enlace>(e: &mut E) -> Result<Version, Fallo> {
    // Con 0xff los nuevos contestan la lista; los antiguos, lo de siempre.
    let r = match orden(e, LEER, &[0xff], 2000) {
        Ok(r) => r,
        Err(primero) => orden(e, LEER, &[], 2000).map_err(|_| primero.en("leer la versión de Intel"))?,
    };
    if let Some(a) = antigua(&r) {
        return Ok(Version::Antigua(a));
    }
    Ok(Version::Nueva(nueva(&r)?))
}
