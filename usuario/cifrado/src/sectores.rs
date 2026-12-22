//! El cifrado por sectores con los nombres que usa LUKS.

use alloc::format;

use cripto::aes::Aes;
use cripto::xts::Xts;

use crate::ErrorCifrado;

/// Bytes de la unidad en que se numeran los sectores para el vector inicial,
/// sea cual sea el tamaño del sector cifrado.
pub(crate) const UNIDAD_IV: u64 = 512;

enum Modo {
    Xts { xts: Xts, corto: bool },
    /// Los de los volúmenes anteriores a XTS: con el número de sector como
    /// vector inicial (`plain`, `plain64`) o cifrado con el resumen de la
    /// clave (`essiv`).
    Cbc { datos: Aes, essiv: Option<Aes>, corto: bool },
}

pub(crate) struct Sectores(Modo);

impl Sectores {
    pub(crate) fn nuevo(nombre: &str, clave: &[u8]) -> Result<Sectores, ErrorCifrado> {
        let desconocido = || ErrorCifrado::NoSoportado(format!("el cifrado «{}»", nombre));
        let modo = match nombre {
            "aes-xts-plain64" => Modo::Xts { xts: Xts::nuevo(clave)?, corto: false },
            "aes-xts-plain" => Modo::Xts { xts: Xts::nuevo(clave)?, corto: true },
            "aes-cbc-plain64" => Modo::Cbc { datos: Aes::nuevo(clave)?, essiv: None, corto: false },
            "aes-cbc-plain" => Modo::Cbc { datos: Aes::nuevo(clave)?, essiv: None, corto: true },
            "aes-cbc-essiv:sha256" => {
                let resumen = crate::Secreto(cripto::sha256(clave).to_vec());
                Modo::Cbc { datos: Aes::nuevo(clave)?, essiv: Some(Aes::nuevo(&resumen.0)?), corto: false }
            }
            _ => return Err(desconocido()),
        };
        Ok(Sectores(modo))
    }

    /// Cifra o descifra en su sitio sectores seguidos de `sector` bytes; el
    /// primero tiene el número `iv` (en unidades de 512 bytes).
    pub(crate) fn procesar(&self, iv: u64, sector: usize, datos: &mut [u8], cifrar: bool) {
        for (i, s) in datos.chunks_mut(sector).enumerate() {
            let n = iv.wrapping_add(i as u64 * (sector as u64 / UNIDAD_IV));
            match &self.0 {
                Modo::Xts { xts, corto } => {
                    let n = if *corto { n & 0xffff_ffff } else { n };
                    if cifrar {
                        xts.cifrar(n, s);
                    } else {
                        xts.descifrar(n, s);
                    }
                }
                Modo::Cbc { datos, essiv, corto } => {
                    let mut vector = u128::from(if *corto { n & 0xffff_ffff } else { n }).to_le_bytes();
                    if let Some(e) = essiv {
                        e.cifrar_bloque(&mut vector);
                    }
                    cbc(datos, vector, s, cifrar);
                }
            }
        }
    }
}

fn cbc(aes: &Aes, vector: [u8; 16], datos: &mut [u8], cifrar: bool) {
    let mut previo = u128::from_le_bytes(vector);
    for bloque in datos.as_chunks_mut::<16>().0 {
        if cifrar {
            *bloque = (u128::from_le_bytes(*bloque) ^ previo).to_le_bytes();
            aes.cifrar_bloque(bloque);
            previo = u128::from_le_bytes(*bloque);
        } else {
            let cifrado = u128::from_le_bytes(*bloque);
            aes.descifrar_bloque(bloque);
            *bloque = (u128::from_le_bytes(*bloque) ^ previo).to_le_bytes();
            previo = cifrado;
        }
    }
}
