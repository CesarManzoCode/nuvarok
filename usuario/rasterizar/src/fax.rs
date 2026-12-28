//! La codificación de fax de ITU-T T.4 (grupo 3, en una y dos dimensiones) y T.6
//! (grupo 4), como la usa `CCITTFaxDecode` (PDF 32000-1 §7.4.6). Las tablas salen
//! de T.4 (RFC 804) y los modos de dos dimensiones de la tabla 1 de T.6.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Los parámetros de `DecodeParms`.
pub struct Parametros {
    pub k: i64,
    pub alineado: bool,
    pub columnas: usize,
    pub filas: usize,
    pub fin_de_bloque: bool,
    pub negro_es_1: bool,
}

/// (largo, código, tramo).
const BLANCAS: [(u8, u16, u16); 91] = [(8, 0b00110101, 0), (6, 0b000111, 1), (4, 0b0111, 2), (4, 0b1000, 3), (4, 0b1011, 4), (4, 0b1100, 5), (4, 0b1110, 6), (4, 0b1111, 7), (5, 0b10011, 8), (5, 0b10100, 9), (5, 0b00111, 10), (5, 0b01000, 11), (6, 0b001000, 12), (6, 0b000011, 13), (6, 0b110100, 14), (6, 0b110101, 15), (6, 0b101010, 16), (6, 0b101011, 17), (7, 0b0100111, 18), (7, 0b0001100, 19), (7, 0b0001000, 20), (7, 0b0010111, 21), (7, 0b0000011, 22), (7, 0b0000100, 23), (7, 0b0101000, 24), (7, 0b0101011, 25), (7, 0b0010011, 26), (7, 0b0100100, 27), (7, 0b0011000, 28), (8, 0b00000010, 29), (8, 0b00000011, 30), (8, 0b00011010, 31), (8, 0b00011011, 32), (8, 0b00010010, 33), (8, 0b00010011, 34), (8, 0b00010100, 35), (8, 0b00010101, 36), (8, 0b00010110, 37), (8, 0b00010111, 38), (8, 0b00101000, 39), (8, 0b00101001, 40), (8, 0b00101010, 41), (8, 0b00101011, 42), (8, 0b00101100, 43), (8, 0b00101101, 44), (8, 0b00000100, 45), (8, 0b00000101, 46), (8, 0b00001010, 47), (8, 0b00001011, 48), (8, 0b01010010, 49), (8, 0b01010011, 50), (8, 0b01010100, 51), (8, 0b01010101, 52), (8, 0b00100100, 53), (8, 0b00100101, 54), (8, 0b01011000, 55), (8, 0b01011001, 56), (8, 0b01011010, 57), (8, 0b01011011, 58), (8, 0b01001010, 59), (8, 0b01001011, 60), (8, 0b00110010, 61), (8, 0b00110011, 62), (8, 0b00110100, 63), (5, 0b11011, 64), (5, 0b10010, 128), (6, 0b010111, 192), (7, 0b0110111, 256), (8, 0b00110110, 320), (8, 0b00110111, 384), (8, 0b01100100, 448), (8, 0b01100101, 512), (8, 0b01101000, 576), (8, 0b01100111, 640), (9, 0b011001100, 704), (9, 0b011001101, 768), (9, 0b011010010, 832), (9, 0b011010011, 896), (9, 0b011010100, 960), (9, 0b011010101, 1024), (9, 0b011010110, 1088), (9, 0b011010111, 1152), (9, 0b011011000, 1216), (9, 0b011011001, 1280), (9, 0b011011010, 1344), (9, 0b011011011, 1408), (9, 0b010011000, 1472), (9, 0b010011001, 1536), (9, 0b010011010, 1600), (6, 0b011000, 1664), (9, 0b010011011, 1728)];
const NEGRAS: [(u8, u16, u16); 91] = [(10, 0b0000110111, 0), (3, 0b010, 1), (2, 0b11, 2), (2, 0b10, 3), (3, 0b011, 4), (4, 0b0011, 5), (4, 0b0010, 6), (5, 0b00011, 7), (6, 0b000101, 8), (6, 0b000100, 9), (7, 0b0000100, 10), (7, 0b0000101, 11), (7, 0b0000111, 12), (8, 0b00000100, 13), (8, 0b00000111, 14), (9, 0b000011000, 15), (10, 0b0000010111, 16), (10, 0b0000011000, 17), (10, 0b0000001000, 18), (11, 0b00001100111, 19), (11, 0b00001101000, 20), (11, 0b00001101100, 21), (11, 0b00000110111, 22), (11, 0b00000101000, 23), (11, 0b00000010111, 24), (11, 0b00000011000, 25), (12, 0b000011001010, 26), (12, 0b000011001011, 27), (12, 0b000011001100, 28), (12, 0b000011001101, 29), (12, 0b000001101000, 30), (12, 0b000001101001, 31), (12, 0b000001101010, 32), (12, 0b000001101011, 33), (12, 0b000011010010, 34), (12, 0b000011010011, 35), (12, 0b000011010100, 36), (12, 0b000011010101, 37), (12, 0b000011010110, 38), (12, 0b000011010111, 39), (12, 0b000001101100, 40), (12, 0b000001101101, 41), (12, 0b000011011010, 42), (12, 0b000011011011, 43), (12, 0b000001010100, 44), (12, 0b000001010101, 45), (12, 0b000001010110, 46), (12, 0b000001010111, 47), (12, 0b000001100100, 48), (12, 0b000001100101, 49), (12, 0b000001010010, 50), (12, 0b000001010011, 51), (12, 0b000000100100, 52), (12, 0b000000110111, 53), (12, 0b000000111000, 54), (12, 0b000000100111, 55), (12, 0b000000101000, 56), (12, 0b000001011000, 57), (12, 0b000001011001, 58), (12, 0b000000101011, 59), (12, 0b000000101100, 60), (12, 0b000001011010, 61), (12, 0b000001100110, 62), (12, 0b000001100111, 63), (10, 0b0000001111, 64), (12, 0b000011001000, 128), (12, 0b000011001001, 192), (12, 0b000001011011, 256), (12, 0b000000110011, 320), (12, 0b000000110100, 384), (12, 0b000000110101, 448), (13, 0b0000001101100, 512), (13, 0b0000001101101, 576), (13, 0b0000001001010, 640), (13, 0b0000001001011, 704), (13, 0b0000001001100, 768), (13, 0b0000001001101, 832), (13, 0b0000001110010, 896), (13, 0b0000001110011, 960), (13, 0b0000001110100, 1024), (13, 0b0000001110101, 1088), (13, 0b0000001110110, 1152), (13, 0b0000001110111, 1216), (13, 0b0000001010010, 1280), (13, 0b0000001010011, 1344), (13, 0b0000001010100, 1408), (13, 0b0000001010101, 1472), (13, 0b0000001011010, 1536), (13, 0b0000001011011, 1600), (13, 0b0000001100100, 1664), (13, 0b0000001100101, 1728)];
const LARGAS: [(u8, u16, u16); 13] = [(11, 0b00000001000, 1792), (11, 0b00000001100, 1856), (11, 0b00000001101, 1920), (12, 0b000000010010, 1984), (12, 0b000000010011, 2048), (12, 0b000000010100, 2112), (12, 0b000000010101, 2176), (12, 0b000000010110, 2240), (12, 0b000000010111, 2304), (12, 0b000000011100, 2368), (12, 0b000000011101, 2432), (12, 0b000000011110, 2496), (12, 0b000000011111, 2560)];

struct Bits<'a> {
    datos: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn quedan(&self) -> usize {
        (self.datos.len() * 8).saturating_sub(self.pos)
    }

    /// Los `n` siguientes (con ceros si se acaban), sin avanzar.
    fn mirar(&self, n: usize) -> u32 {
        (self.pos..self.pos + n).fold(0, |v, i| {
            let b = self.datos.get(i / 8).map_or(0, |b| u32::from(b >> (7 - i % 8)) & 1);
            v << 1 | b
        })
    }

    fn avanzar(&mut self, n: usize) {
        self.pos += n;
    }

    fn alinear(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }

    /// Salta el relleno de ceros y un EOL (000000000001) si es lo que viene.
    fn saltar_eol(&mut self) -> bool {
        let inicio = self.pos;
        while self.quedan() > 12 && self.mirar(12) == 0 {
            self.avanzar(1);
        }
        if self.mirar(12) == 1 {
            self.avanzar(12);
            return true;
        }
        self.pos = inicio;
        false
    }

    /// Un tramo entero (los códigos de relleno y el de terminación).
    fn tramo(&mut self, negro: bool) -> Option<usize> {
        let propia: &[(u8, u16, u16)] = if negro { &NEGRAS } else { &BLANCAS };
        let mut total = 0usize;
        loop {
            let palabra = self.mirar(13);
            let (largo, _, v) = *propia
                .iter()
                .chain(&LARGAS)
                .find(|(largo, codigo, _)| palabra >> (13 - u32::from(*largo)) == u32::from(*codigo))?;
            self.avanzar(usize::from(largo));
            total += usize::from(v);
            if v < 64 || total > 1 << 20 {
                return Some(total);
            }
        }
    }
}

enum Modo {
    Paso,
    Horizontal,
    Vertical(i64),
}

fn modo(b: &mut Bits<'_>) -> Option<Modo> {
    let p = b.mirar(7);
    let (largo, m) = if p >> 6 == 1 {
        (1, Modo::Vertical(0))
    } else if p >> 4 == 0b011 {
        (3, Modo::Vertical(1))
    } else if p >> 4 == 0b010 {
        (3, Modo::Vertical(-1))
    } else if p >> 4 == 0b001 {
        (3, Modo::Horizontal)
    } else if p >> 3 == 0b0001 {
        (4, Modo::Paso)
    } else if p >> 1 == 0b000011 {
        (6, Modo::Vertical(2))
    } else if p >> 1 == 0b000010 {
        (6, Modo::Vertical(-2))
    } else if p == 0b0000011 {
        (7, Modo::Vertical(3))
    } else if p == 0b0000010 {
        (7, Modo::Vertical(-3))
    } else {
        return None;
    };
    b.avanzar(largo);
    Some(m)
}

/// Una línea en una dimensión: los cambios de color, en orden.
fn linea_1d(b: &mut Bits<'_>, columnas: usize, cambios: &mut Vec<usize>) -> bool {
    let (mut x, mut negro) = (0, false);
    while x < columnas {
        let Some(n) = b.tramo(negro) else { return false };
        x += n;
        cambios.push(x.min(columnas));
        negro = !negro;
        if cambios.len() > columnas + 2 {
            return false;
        }
    }
    true
}

/// Una línea en dos dimensiones respecto de la anterior.
fn linea_2d(b: &mut Bits<'_>, columnas: usize, referencia: &[usize], cambios: &mut Vec<usize>) -> bool {
    let mut a0: i64 = -1;
    let mut negro = false;
    let columnas_i = columnas as i64;
    while a0 < columnas_i {
        // b1: el primer cambio de la referencia a la derecha de a0 hacia el color
        // contrario al de a0. Los pares pasan de blanco a negro.
        let mut i = referencia.partition_point(|&v| v as i64 <= a0);
        if i % 2 != usize::from(negro) {
            i += 1;
        }
        let en = |k: usize| referencia.get(k).map_or(columnas_i, |&v| v as i64);
        let (b1, b2) = (en(i), en(i + 1));
        let Some(m) = modo(b) else { return false };
        match m {
            Modo::Paso => a0 = b2,
            Modo::Horizontal => {
                let (Some(n1), Some(n2)) = (b.tramo(negro), b.tramo(!negro)) else { return false };
                let a1 = (a0.max(0) + n1 as i64).min(columnas_i);
                let a2 = (a1 + n2 as i64).min(columnas_i);
                cambios.push(a1 as usize);
                cambios.push(a2 as usize);
                a0 = a2;
            }
            Modo::Vertical(d) => {
                let a1 = (b1 + d).clamp(a0.max(0), columnas_i);
                cambios.push(a1 as usize);
                a0 = a1;
                negro = !negro;
            }
        }
        if cambios.len() > 2 * columnas + 4 {
            return false;
        }
    }
    true
}

/// Las filas descomprimidas, a un bit por píxel y cada una en sus bytes. Si los
/// datos se cortan, se devuelve lo que haya.
pub fn descodificar(datos: &[u8], p: &Parametros, limite: usize) -> Result<Vec<u8>, String> {
    if p.columnas == 0 || p.columnas > 1 << 16 {
        return Err(format!("fax de {} columnas, que no se dibuja", p.columnas));
    }
    let por_fila = p.columnas.div_ceil(8);
    let filas = if p.filas == 0 { limite / por_fila } else { p.filas.min(limite / por_fila) };
    let mut b = Bits { datos, pos: 0 };
    let mut salida = Vec::new();
    let mut referencia: Vec<usize> = Vec::new();
    let mut cambios: Vec<usize> = Vec::new();
    let blanco = if p.negro_es_1 { 0u8 } else { 0xFF };
    for _ in 0..filas {
        if p.alineado {
            b.alinear();
        }
        if p.k >= 0 {
            let eol = b.saltar_eol();
            // Dos EOL seguidos: fin del documento (RTC).
            if eol && p.fin_de_bloque && b.mirar(12) == 1 {
                break;
            }
        } else if p.fin_de_bloque && b.mirar(24) == 0x001001 {
            // EOFB.
            break;
        }
        if b.quedan() == 0 || (b.quedan() < 8 && b.mirar(b.quedan()) == 0) {
            break;
        }
        let dos = p.k < 0
            || (p.k > 0 && {
                let bit = b.mirar(1);
                b.avanzar(1);
                bit == 0
            });
        cambios.clear();
        let bien = if dos {
            linea_2d(&mut b, p.columnas, &referencia, &mut cambios)
        } else {
            linea_1d(&mut b, p.columnas, &mut cambios)
        };
        if !bien && cambios.is_empty() {
            break;
        }
        let inicio = salida.len();
        salida.try_reserve(por_fila).map_err(|_| String::from("sin memoria para un fax"))?;
        salida.resize(inicio + por_fila, blanco);
        // Los tramos negros van de un cambio par al siguiente.
        for par in cambios.chunks(2) {
            let desde = par[0];
            let hasta = par.get(1).copied().unwrap_or(p.columnas).min(p.columnas);
            for x in desde..hasta {
                salida[inicio + x / 8] ^= 0x80 >> (x % 8);
            }
        }
        core::mem::swap(&mut referencia, &mut cambios);
        if !bien {
            break;
        }
    }
    Ok(salida)
}
