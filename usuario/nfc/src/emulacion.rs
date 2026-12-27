//! Lo que contesta quien se presenta como una etiqueta de tipo 4 (NFC Forum
//! Type 4 Tag, mapeo 2.0), de solo lectura.

use alloc::vec::Vec;

/// La aplicación NDEF del mapeo 2.0.
pub const AID: [u8; 7] = [0xd2, 0x76, 0x00, 0x00, 0x85, 0x01, 0x01];
const ARCHIVO_CC: u16 = 0xe103;
const ARCHIVO_NDEF: u16 = 0xe104;
/// Lo más que se da o se toma en una APDU.
const MAX_LE: u16 = 0xf0;

const BIEN: [u8; 2] = [0x90, 0x00];
const NO_ESTA: [u8; 2] = [0x6a, 0x82];
const PROHIBIDO: [u8; 2] = [0x69, 0x82];
const FUERA: [u8; 2] = [0x6b, 0x00];
const NO_SE: [u8; 2] = [0x6d, 0x00];

pub struct Tipo4 {
    cc: Vec<u8>,
    /// NLEN y el mensaje.
    ndef: Vec<u8>,
    aplicacion: bool,
    archivo: u16,
    leido: bool,
}

impl Tipo4 {
    /// `None` si el mensaje no cabe en un archivo NDEF.
    pub fn nueva(mensaje: &[u8]) -> Option<Tipo4> {
        let largo = u16::try_from(mensaje.len()).ok().filter(|n| *n <= 0xfffc)?;
        let mut ndef = largo.to_be_bytes().to_vec();
        ndef.extend_from_slice(mensaje);
        let tamano = largo + 2;
        let [ta, tb] = tamano.to_be_bytes();
        let [le_a, le_b] = MAX_LE.to_be_bytes();
        let [f_a, f_b] = ARCHIVO_NDEF.to_be_bytes();
        // CCLEN, versión 2.0, MLe, MLc y el TLV del archivo NDEF: se lee sin
        // clave y no se escribe.
        let cc = alloc::vec![0, 15, 0x20, le_a, le_b, le_a, le_b, 0x04, 0x06, f_a, f_b, ta, tb, 0x00, 0xff];
        Some(Tipo4 { cc, ndef, aplicacion: false, archivo: 0, leido: false })
    }

    /// Si ya se leyó el mensaje entero.
    pub fn leido(&self) -> bool {
        self.leido
    }

    pub fn responder(&mut self, apdu: &[u8]) -> Vec<u8> {
        let [cla, ins, p1, p2, ref resto @ ..] = *apdu else { return FUERA.to_vec() };
        if cla != 0 {
            return NO_SE.to_vec();
        }
        match ins {
            0xa4 => {
                let datos = resto.split_first().and_then(|(&n, r)| r.get(..usize::from(n))).unwrap_or_default();
                if p1 == 0x04 {
                    self.aplicacion = datos == AID;
                    self.archivo = 0;
                    return if self.aplicacion { BIEN } else { NO_ESTA }.to_vec();
                }
                let [a, b] = *datos else { return NO_ESTA.to_vec() };
                let id = u16::from_be_bytes([a, b]);
                if !self.aplicacion || (id != ARCHIVO_CC && id != ARCHIVO_NDEF) {
                    return NO_ESTA.to_vec();
                }
                self.archivo = id;
                BIEN.to_vec()
            }
            0xb0 => {
                let archivo = match self.archivo {
                    ARCHIVO_CC => &self.cc,
                    ARCHIVO_NDEF => &self.ndef,
                    _ => return NO_ESTA.to_vec(),
                };
                let desde = usize::from(u16::from_be_bytes([p1, p2]));
                let le = match resto.first() {
                    Some(0) | None => usize::from(MAX_LE),
                    Some(&n) => usize::from(n),
                };
                let Some(cola) = archivo.get(desde..) else { return FUERA.to_vec() };
                let trozo = &cola[..le.min(cola.len())];
                if self.archivo == ARCHIVO_NDEF && desde + trozo.len() == archivo.len() {
                    self.leido = true;
                }
                let mut r = trozo.to_vec();
                r.extend_from_slice(&BIEN);
                r
            }
            0xd6 => PROHIBIDO.to_vec(),
            _ => NO_SE.to_vec(),
        }
    }
}
