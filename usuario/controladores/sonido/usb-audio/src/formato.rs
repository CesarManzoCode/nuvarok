//! De las muestras del servicio (PCM con el byte bajo primero) a las del aparato
//! y de vuelta. Las dos pasan por un entero de 32 bits justificado a la
//! izquierda, que es como USB Audio alinea las suyas en su hueco.

use alloc::vec::Vec;

/// Cómo son las muestras en el cable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codificacion {
    Pcm,
    /// 8 bits sin signo.
    Pcm8,
    Flotante,
    /// Ráfagas IEC 61937 (audio comprimido): palabras que no se tocan.
    Comprimido,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Muestra {
    pub codificacion: Codificacion,
    /// Bytes de cada muestra en el cable, 1 a 4.
    pub hueco: usize,
    pub bits: u32,
}

impl Muestra {
    fn leer(&self, b: &[u8]) -> i32 {
        let mut c = [0u8; 4];
        match self.codificacion {
            Codificacion::Flotante => {
                c.copy_from_slice(&b[..4]);
                // La conversión satura y deja en 0 lo que no es un número.
                (f32::from_le_bytes(c).clamp(-1.0, 1.0) * 2_147_483_648.0) as i32
            }
            Codificacion::Pcm8 => (i32::from(b[0]) - 128) << 24,
            Codificacion::Pcm | Codificacion::Comprimido => {
                c[4 - self.hueco..].copy_from_slice(&b[..self.hueco]);
                i32::from_le_bytes(c)
            }
        }
    }

    fn escribir(&self, v: i32, sale: &mut Vec<u8>) {
        match self.codificacion {
            Codificacion::Flotante => sale.extend_from_slice(&(v as f32 / 2_147_483_648.0).to_le_bytes()),
            Codificacion::Pcm8 => sale.push(((v >> 24) + 128) as u8),
            Codificacion::Pcm | Codificacion::Comprimido => sale.extend_from_slice(&v.to_le_bytes()[4 - self.hueco..]),
        }
    }
}

/// Bytes de una muestra del servicio con `bits`.
pub fn ancho(bits: u32) -> usize {
    match bits {
        8 => 1,
        16 => 2,
        _ => 4,
    }
}

/// Muestras del servicio al cable. Lo que no llene una muestra se ignora.
pub fn al_cable(bits: u32, muestra: Muestra, datos: &[u8], sale: &mut Vec<u8>) {
    for b in datos.chunks_exact(ancho(bits)) {
        let v = match bits {
            8 => (i32::from(b[0]) - 128) << 24,
            16 => i32::from(i16::from_le_bytes([b[0], b[1]])) << 16,
            _ => i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        };
        muestra.escribir(v, sale);
    }
}

pub fn del_cable(muestra: Muestra, bits: u32, datos: &[u8], sale: &mut Vec<u8>) {
    for b in datos.chunks_exact(muestra.hueco) {
        let v = muestra.leer(b);
        match bits {
            8 => sale.push(((v >> 24) + 128) as u8),
            16 => sale.extend_from_slice(&((v >> 16) as i16).to_le_bytes()),
            _ => sale.extend_from_slice(&v.to_le_bytes()),
        }
    }
}
