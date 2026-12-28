//! Un cuadro JPEG antes de dárselo al motor: se recorre entero, se rechaza lo
//! que el motor no lee y se arma de nuevo solo con lo que decodifica. El motor
//! escribe tanto como diga la cabecera: por eso su tamaño se comprueba aquí y
//! no puede venir una segunda cabecera después.

use alloc::format;
use alloc::vec::Vec;

use crate::interfaz::{Falla, R};

const INICIO: u8 = 0xd8;
const FIN: u8 = 0xd9;
const CUADRO_BASE: u8 = 0xc0;
const HUFFMAN: u8 = 0xc4;
const BARRIDO: u8 = 0xda;
const CUANTIZACION: u8 = 0xdb;
const REINICIOS: u8 = 0xdd;
const COMENTARIO: u8 = 0xfe;

pub struct Cuadro {
    pub datos: Vec<u8>,
    pub ancho: u32,
    pub alto: u32,
}

fn mal(texto: &str) -> Falla {
    Falla::nueva(format!("JPEG: {}", texto))
}

/// Tamaño e identificadores de los componentes de una cabecera de cuadro.
fn cabecera(c: &[u8]) -> R<(u32, u32, [u8; 3])> {
    let &[bits, a1, a0, n1, n0, componentes, ref resto @ ..] = c else { return Err(mal("la cabecera del cuadro está cortada")) };
    if bits != 8 {
        return Err(mal(&format!("{} bits por color; el motor lee 8", bits)));
    }
    let &[id0, m0, _, id1, m1, _, id2, m2, _] = resto else {
        return Err(mal(&format!("{} componentes; se leen los de 3 (YCbCr)", componentes)));
    };
    if componentes != 3 || (m0, m1, m2) != (0x22, 0x11, 0x11) {
        return Err(mal(&format!("muestreo {:#04x}/{:#04x}/{:#04x}; se lee el 4:2:0, que sale como NV12", m0, m1, m2)));
    }
    let (alto, ancho) = (u32::from(u16::from_be_bytes([a1, a0])), u32::from(u16::from_be_bytes([n1, n0])));
    if ancho == 0 || alto == 0 {
        return Err(mal(&format!("la cabecera dice {}×{}", ancho, alto)));
    }
    Ok((ancho, alto, [id0, id1, id2]))
}

/// El barrido debe traer los tres componentes juntos y en orden.
fn barrido(s: &[u8], ids: [u8; 3]) -> R<()> {
    match *s {
        [3, a, ta, b, tb, c, tc, 0, 63, 0] if [a, b, c] == ids && [ta, tb, tc].iter().all(|t| t & 0xee == 0) => Ok(()),
        _ => Err(mal("el barrido no es el único y completo de un JPEG básico")),
    }
}

/// Dónde acaban los datos del barrido (la marca de fin, sin incluirla).
fn fin_de_datos(d: &[u8]) -> R<usize> {
    let mut i = 0;
    while let Some(&b) = d.get(i) {
        if b != 0xff {
            i += 1;
            continue;
        }
        match d.get(i + 1) {
            Some(0x00 | 0xd0..=0xd7) => i += 2,
            Some(0xff) => i += 1,
            Some(&FIN) => return Ok(i),
            Some(m) => return Err(mal(&format!("la marca {:#04x} en medio de los datos: más de un barrido no se lee", m))),
            None => break,
        }
    }
    Err(mal("se acaba sin la marca de fin"))
}

pub fn revisar(d: &[u8]) -> R<Cuadro> {
    if d.get(..2) != Some(&[0xff, INICIO]) {
        return Err(mal("no empieza con la marca de inicio"));
    }
    let (mut cuantizacion, mut huffman, mut reinicios) = (Vec::new(), Vec::new(), Vec::new());
    let mut cuadro: Option<(&[u8], (u32, u32, [u8; 3]))> = None;
    let mut i = 2;
    loop {
        let (Some(0xff), Some(&marca)) = (d.get(i), d.get(i + 1)) else { return Err(mal(&format!("falta una marca en el byte {}", i))) };
        if marca == 0xff {
            i += 1;
            continue;
        }
        let largo = match (d.get(i + 2), d.get(i + 3)) {
            (Some(&a), Some(&b)) => usize::from(u16::from_be_bytes([a, b])),
            _ => return Err(mal("se acaba en medio de una marca")),
        };
        let fin = i + 2 + largo;
        // El segmento entero, con su marca, y lo que lleva dentro.
        let (Some(entero), Some(dentro)) = (d.get(i..fin), d.get(i + 4..fin)) else {
            return Err(mal(&format!("el segmento {:#04x} mide {} bytes y se sale", marca, largo)));
        };
        match marca {
            CUANTIZACION => cuantizacion.extend_from_slice(entero),
            HUFFMAN => huffman.extend_from_slice(entero),
            REINICIOS => {
                reinicios.clear();
                reinicios.extend_from_slice(entero);
            }
            CUADRO_BASE if cuadro.is_none() => cuadro = Some((entero, cabecera(dentro)?)),
            BARRIDO => {
                let Some((cabeza, (ancho, alto, ids))) = cuadro else { return Err(mal("el barrido viene antes que la cabecera")) };
                barrido(dentro, ids)?;
                if cuantizacion.is_empty() || huffman.is_empty() {
                    return Err(mal("no trae sus tablas de cuantización o de Huffman"));
                }
                let resto = &d[fin..];
                let cuerpo = &resto[..fin_de_datos(resto)?];
                let mut datos = Vec::with_capacity(d.len() + 2);
                datos.extend_from_slice(&[0xff, INICIO]);
                for parte in [&cuantizacion[..], &huffman[..], &reinicios[..], cabeza, entero, cuerpo] {
                    datos.extend_from_slice(parte);
                }
                datos.extend_from_slice(&[0xff, FIN]);
                return Ok(Cuadro { datos, ancho, alto });
            }
            // Datos de la aplicación y comentarios: el motor no los necesita.
            0xe0..=0xef | COMENTARIO => {}
            _ => return Err(mal(&format!("la marca {:#04x}: solo se lee el JPEG básico (Huffman, sin progresivo)", marca))),
        }
        i = fin;
    }
}
