//! Los descriptores de recepción: qué trae cada paquete, con qué tasa llegó, y
//! la señal que informa la capa física aparte.

use controlador::familias::wifi::{Ancho, Formato, TASAS_LEGADAS, Tasa, Trama, recibida};
use realtek_wifi::datos::palabra;

/// Una trama de 802.11.
pub const TRAMA: u8 = 0;
/// El informe de la capa física sobre una transmisión oída.
pub const INFORME: u8 = 1;
/// Un aviso del firmware.
pub const C2H: u8 = 10;

/// Un paquete de los que llegan, con lo que dice su descriptor.
pub struct Paquete<'a> {
    pub tipo: u8,
    pub datos: &'a [u8],
    /// Las tramas de una misma transmisión y su informe llevan el mismo.
    pub ppdu: u8,
    /// Al principio de los datos van los del MAC.
    pub datos_mac: bool,
    tasa: u16,
    ancho: u8,
    intervalo: u8,
    tsf: u32,
    fcs_mal: bool,
    descifrada: bool,
}

/// Si un aviso es el informe de entrega de una trama enviada: su número y si la
/// acusaron.
pub fn informe_de_entrega(c2h: &[u8]) -> Option<(u8, bool)> {
    if c2h.len() < 12 {
        return None;
    }
    // Categoría 1 (MAC), clase 9 (varios), función 1.
    let w0 = palabra(c2h, 0);
    if w0 & 0x3 != 1 || (w0 >> 2) & 0x3f != 0x9 || (w0 >> 8) & 0xff != 1 {
        return None;
    }
    let w2 = palabra(c2h, 8);
    Some((((w2 >> 8) & 0x0f) as u8, (w2 >> 6) & 0x3 == 0))
}

/// Lo que sigue al descriptor del primer paquete de un bloque: en los informes
/// de liberación por PCIe, una palabra por trama hasta el final del búfer.
pub fn tras_descriptor(b: &[u8]) -> &[u8] {
    if b.len() < 16 {
        return &[];
    }
    let w0 = palabra(b, 0);
    let corrido = ((w0 >> 14) & 0x3) as usize * 2;
    let informacion = ((w0 >> 28) & 0x7) as usize * 8;
    let descriptor = if w0 & 1 << 31 != 0 { 32 } else { 16 };
    b.get(descriptor + corrido + informacion..).unwrap_or(&[])
}

/// Los paquetes de un bloque: cada uno con su descriptor delante y alineado a
/// ocho bytes.
pub struct Paquetes<'a>(pub &'a [u8]);

impl<'a> Iterator for Paquetes<'a> {
    type Item = Paquete<'a>;

    fn next(&mut self) -> Option<Paquete<'a>> {
        let b = self.0;
        if b.len() < 16 {
            return None;
        }
        let (w0, w1, w2, w3) = (palabra(b, 0), palabra(b, 4), palabra(b, 8), palabra(b, 12));
        let largo = (w0 & 0x3fff) as usize;
        let corrido = ((w0 >> 14) & 0x3) as usize * 2;
        let informacion = ((w0 >> 28) & 0x7) as usize * 8;
        let descriptor = if w0 & 1 << 31 != 0 { 32 } else { 16 };
        let desde = descriptor + corrido + informacion;
        let fin = desde.checked_add(largo)?;
        let datos = b.get(desde..fin)?;
        if largo == 0 {
            return None;
        }
        self.0 = b.get(fin.next_multiple_of(8)..).unwrap_or(&[]);
        let fcs_mal = w3 & 1 << 9 != 0;
        Some(Paquete {
            tipo: ((w0 >> 24) & 0x0f) as u8,
            datos,
            ppdu: ((w1 >> 4) & 0x7) as u8,
            datos_mac: w0 & 1 << 23 != 0,
            tasa: ((w1 >> 16) & 0x1ff) as u16,
            ancho: (w1 >> 30) as u8,
            intervalo: ((w1 >> 25) & 0x7) as u8,
            tsf: w2,
            fcs_mal,
            descifrada: w3 & 1 << 2 != 0 && w3 & 1 << 10 == 0 && !fcs_mal,
        })
    }
}

impl Paquete<'_> {
    fn tasa(&self) -> Option<Tasa> {
        let ancho = match self.ancho {
            0 => Ancho::M20,
            1 => Ancho::M40,
            2 => Ancho::M80,
            _ => Ancho::M160,
        };
        let indice = (self.tasa & 0x7f) as u8;
        let (mcs, flujos) = (indice & 0x0f, ((indice >> 4) & 0x7) + 1);
        Some(match self.tasa >> 7 {
            0 => Tasa::Legado { x100k: *TASAS_LEGADAS.get(usize::from(mcs))?, preambulo_corto: false },
            1 => Tasa::Ht { mcs: indice & 0x1f, ancho, gi_corto: self.intervalo != 0 },
            2 => Tasa::Vht { mcs, flujos, ancho, gi_corto: self.intervalo != 0 },
            _ => {
                // El chip cuenta juntos el intervalo de guarda y el tamaño de
                // los símbolos.
                let gi = match self.intervalo {
                    1 | 3 | 5 => 0,
                    2 | 4 => 1,
                    _ => 2,
                };
                Tasa::He { mcs, flujos, ancho, gi, dcm: false }
            }
        })
    }

    /// La trama como la quiere el servicio. El chip la entrega con su FCS.
    pub fn trama(&self, mhz: u16) -> Option<Trama> {
        let datos = self.datos.get(..self.datos.len().checked_sub(4)?)?;
        if datos.len() < 10 {
            return None;
        }
        let mut t = Trama {
            datos: datos.to_vec(),
            formato: Formato::Dot11,
            mhz,
            tsf: u64::from(self.tsf),
            tasa: self.tasa(),
            ..Trama::default()
        };
        if self.fcs_mal {
            t.marcas |= recibida::FCS_MAL;
        }
        if self.descifrada {
            t.marcas |= recibida::DESCIFRADA;
        }
        Some(t)
    }

    /// La señal de un informe: la de la transmisión y la de cada antena, en dBm.
    pub fn senal(&self) -> Option<(i8, [i8; 4])> {
        let b = self.datos;
        let mut desde = 0usize;
        if self.datos_mac {
            if b.len() < 8 {
                return None;
            }
            let (w0, w1) = (palabra(b, 0), palabra(b, 4));
            let usuarios = (w0 & 0x0f) as usize;
            // Los usuarios se rellenan hasta un número par de palabras.
            desde = 8 + (usuarios + (usuarios & 1)) * 4;
            if w0 & 1 << 29 != 0 {
                desde += 96;
            }
            desde += ((w1 >> 16) & 0xff) as usize * 8;
        }
        let informe = b.get(desde..)?;
        if informe.len() < 8 {
            return None;
        }
        let (w0, w1) = (palabra(informe, 0), palabra(informe, 4));
        if w0 & 1 << 7 == 0 || ((w0 >> 8) & 0xff) as usize * 8 != informe.len() {
            return None;
        }
        // El chip mide en medios decibelios sobre -110 dBm.
        let dbm = |v: u32| (i32::from(v as u8) / 2 - 110).clamp(-128, 0) as i8;
        Some((dbm(w0 >> 24), [dbm(w1), dbm(w1 >> 8), 0, 0]))
    }
}
