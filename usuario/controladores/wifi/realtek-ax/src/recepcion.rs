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
    /// La banda base (0 o 1) que la recibió.
    pub banda: u8,
    /// Los 802.11be codifican de otra forma la tasa y la cabecera del informe.
    be: bool,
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

/// Lo mismo en el 8922A, cuyo informe es más largo: el número y el resultado
/// van en la duodécima palabra.
pub fn informe_de_entrega_be(c2h: &[u8]) -> Option<(u8, bool)> {
    if c2h.len() < 52 {
        return None;
    }
    let w0 = palabra(c2h, 0);
    if w0 & 0x3 != 1 || (w0 >> 2) & 0x3f != 0x9 || (w0 >> 8) & 0xff != 1 {
        return None;
    }
    let w12 = palabra(c2h, 48);
    Some((((w12 >> 12) & 0x0f) as u8, (w12 >> 8) & 0x3 == 0))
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

/// Largo del descriptor de recepción de los 802.11be y bytes que separan su
/// final del contenido (corrimiento, datos del controlador, informe de la capa
/// física y cabecera convertida).
fn medidas_be(w0: u32) -> (usize, usize) {
    let descriptor = if w0 & 1 << 31 != 0 { 40 } else { 24 };
    let relleno = ((w0 >> 14) & 0x3) as usize * 2
        + ((w0 >> 18) & 0x3) as usize * 8
        + ((w0 >> 20) & 0x3) as usize * 16
        + ((w0 >> 22) & 0x3) as usize * 8;
    (descriptor, relleno)
}

/// Lo mismo que `tras_descriptor` en los 802.11be.
pub fn tras_descriptor_be(b: &[u8]) -> &[u8] {
    if b.len() < 24 {
        return &[];
    }
    let (descriptor, relleno) = medidas_be(palabra(b, 0));
    b.get(descriptor + relleno..).unwrap_or(&[])
}

/// El paquete de un bloque de un chip 802.11be: por PCIe llega uno por bloque.
pub fn paquete_be(b: &[u8]) -> Option<Paquete<'_>> {
    if b.len() < 24 {
        return None;
    }
    let (w0, w3, w4, w5) = (palabra(b, 0), palabra(b, 12), palabra(b, 16), palabra(b, 20));
    let (descriptor, relleno) = medidas_be(w0);
    let desde = descriptor + relleno;
    let largo = (w0 & 0x3fff) as usize;
    let datos = b.get(desde..desde.checked_add(largo)?).filter(|d| !d.is_empty())?;
    let tipo = ((w0 >> 24) & 0x3f) as u8;
    let fcs_mal = w3 & 1 << 6 != 0;
    Some(Paquete {
        tipo,
        datos,
        ppdu: ((w4 >> 8) & 0x7) as u8,
        datos_mac: tipo == INFORME,
        banda: u8::from(w0 & 1 << 30 != 0),
        be: true,
        tasa: (w4 >> 20) as u16,
        ancho: ((w4 >> 12) & 0x7) as u8,
        intervalo: ((w4 >> 16) & 0x7) as u8,
        tsf: w5,
        fcs_mal,
        descifrada: w3 & 1 << 8 != 0 && w3 & 1 << 7 == 0 && !fcs_mal,
    })
}

/// Los paquetes de un bloque de un 802.11be: por PCIe uno solo; por USB, los
/// que quepan, alineados a dieciséis bytes.
pub fn paquetes_be(b: &[u8], usb: bool) -> impl Iterator<Item = Paquete<'_>> {
    let mut queda = b;
    core::iter::from_fn(move || {
        let paquete = paquete_be(queda)?;
        let (descriptor, relleno) = medidas_be(palabra(queda, 0));
        let fin = descriptor + relleno + paquete.datos.len();
        queda = if usb { queda.get(fin.next_multiple_of(16)..).unwrap_or(&[]) } else { &[] };
        Some(paquete)
    })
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
            banda: 0,
            be: false,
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
            3 => Ancho::M160,
            _ => Ancho::M320,
        };
        // 802.11ax: modo en [8:7], flujos en [6:4] y MCS en [3:0]. 802.11be:
        // modo en [10:8], flujos en [7:5] y MCS en [4:0].
        let (modo, indice, mcs, flujos) = if self.be {
            let indice = (self.tasa & 0x1f) as u8;
            (self.tasa >> 8, indice, indice & 0x0f, ((self.tasa >> 5) & 0x7) as u8 + 1)
        } else {
            let indice = (self.tasa & 0x7f) as u8;
            (self.tasa >> 7, indice, indice & 0x0f, ((indice >> 4) & 0x7) + 1)
        };
        Some(match modo & 0x7 {
            0 => Tasa::Legado { x100k: *TASAS_LEGADAS.get(usize::from(mcs))?, preambulo_corto: false },
            1 => Tasa::Ht { mcs: indice & 0x1f, ancho, gi_corto: self.intervalo != 0 },
            2 => Tasa::Vht { mcs, flujos, ancho, gi_corto: self.intervalo != 0 },
            clase => {
                // El chip cuenta juntos el intervalo de guarda y el tamaño de
                // los símbolos.
                let gi = match self.intervalo {
                    1 | 3 | 5 => 0,
                    2 | 4 => 1,
                    _ => 2,
                };
                if clase == 4 {
                    Tasa::Eht { mcs: (self.tasa & 0x0f) as u8, flujos, ancho, gi }
                } else {
                    Tasa::He { mcs, flujos, ancho, gi, dcm: false }
                }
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
            // En los 802.11be el número de usuarios y el largo de la cabecera
            // física van en la primera palabra, y los contadores ocupan más.
            if self.be && w0 & 1 << 27 != 0 {
                return None;
            }
            let usuarios = (w0 & if self.be { 0x1f } else { 0x0f }) as usize;
            // Los usuarios se rellenan hasta un número par de palabras.
            desde = 8 + (usuarios + (usuarios & 1)) * 4;
            if w0 & 1 << 29 != 0 {
                desde += if self.be { 128 } else { 96 };
            }
            let fisica = if self.be { w0 >> 16 } else { w1 >> 16 };
            desde += (fisica & 0xff) as usize * 8;
        }
        let informe = b.get(desde..)?;
        if informe.len() < 8 {
            return None;
        }
        let (w0, w1) = (palabra(informe, 0), palabra(informe, 4));
        // El largo que declara; en los 802.11be no cuenta los 8 de la cabecera.
        let cabecera = if self.be { 8 } else { 0 };
        if w0 & 1 << 7 == 0 || ((w0 >> 8) & 0xff) as usize * 8 + cabecera != informe.len() {
            return None;
        }
        // El chip mide en medios decibelios sobre -110 dBm.
        let dbm = |v: u32| (i32::from(v as u8) / 2 - 110).clamp(-128, 0) as i8;
        Some((dbm(w0 >> 24), [dbm(w1), dbm(w1 >> 8), 0, 0]))
    }
}
