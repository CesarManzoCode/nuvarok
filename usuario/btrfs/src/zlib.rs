//! Descompresión zlib (RFC 1950) con deflate (RFC 1951), escrita a partir de
//! las especificaciones. Btrfs guarda cada extensión comprimida con zlib
//! como un flujo zlib completo.

use alloc::vec::Vec;

/// Por qué no se pudo descomprimir.
pub type Error = &'static str;

struct Bits<'a> {
    datos: &'a [u8],
    pos: usize,
    acumulado: u32,
    cuenta: u32,
}

impl<'a> Bits<'a> {
    fn bit(&mut self, n: u32) -> Result<u32, Error> {
        while self.cuenta < n {
            if self.pos >= self.datos.len() {
                return Err("zlib: el flujo comprimido se acaba antes de tiempo");
            }
            self.acumulado |= (self.datos[self.pos] as u32) << self.cuenta;
            self.pos += 1;
            self.cuenta += 8;
        }
        let v = if n == 32 { self.acumulado } else { self.acumulado & ((1u32 << n) - 1) };
        self.acumulado = if n == 32 { 0 } else { self.acumulado >> n };
        self.cuenta -= n;
        Ok(v)
    }

    fn alinear(&mut self) {
        self.acumulado = 0;
        self.cuenta = 0;
    }
}

/// Código de Huffman canónico: cuántos códigos hay de cada largo y los
/// símbolos ordenados por código.
struct Huffman {
    cuenta: [u16; 16],
    simbolos: Vec<u16>,
}

impl Huffman {
    fn nuevo(largos: &[u8]) -> Result<Huffman, Error> {
        let mut cuenta = [0u16; 16];
        for &l in largos {
            cuenta[l as usize] += 1;
        }
        cuenta[0] = 0;
        // Que el código no esté sobrecargado.
        let mut izquierda: i32 = 1;
        for l in 1..16 {
            izquierda <<= 1;
            izquierda -= cuenta[l] as i32;
            if izquierda < 0 {
                return Err("zlib: código de Huffman con más códigos de los posibles");
            }
        }
        let mut desp = [0u16; 16];
        for l in 1..15 {
            desp[l + 1] = desp[l] + cuenta[l];
        }
        let mut simbolos = alloc::vec![0u16; largos.len()];
        for (s, &l) in largos.iter().enumerate() {
            if l != 0 {
                simbolos[desp[l as usize] as usize] = s as u16;
                desp[l as usize] += 1;
            }
        }
        Ok(Huffman { cuenta, simbolos })
    }

    fn decodificar(&self, bits: &mut Bits<'_>) -> Result<u16, Error> {
        let mut codigo: i32 = 0;
        let mut primero: i32 = 0;
        let mut indice: i32 = 0;
        for l in 1..16 {
            codigo |= bits.bit(1)? as i32;
            let c = self.cuenta[l] as i32;
            if codigo - c < primero {
                return Ok(self.simbolos[(indice + (codigo - primero)) as usize]);
            }
            indice += c;
            primero += c;
            primero <<= 1;
            codigo <<= 1;
        }
        Err("zlib: código de Huffman inválido")
    }
}

const BASE_LARGO: [u16; 29] =
    [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const EXTRA_LARGO: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const BASE_DIST: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const EXTRA_DIST: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const ORDEN_LARGOS: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

fn bloque_con_codigos(bits: &mut Bits<'_>, salida: &mut Vec<u8>, limite: usize, lit: &Huffman, dist: &Huffman) -> Result<(), Error> {
    loop {
        let s = lit.decodificar(bits)?;
        if s < 256 {
            if salida.len() >= limite {
                return Err("zlib: los datos descomprimidos pasan del tamaño esperado");
            }
            salida.push(s as u8);
        } else if s == 256 {
            return Ok(());
        } else {
            let s = (s - 257) as usize;
            if s >= 29 {
                return Err("zlib: símbolo de largo inválido");
            }
            let largo = BASE_LARGO[s] as usize + bits.bit(EXTRA_LARGO[s] as u32)? as usize;
            let d = dist.decodificar(bits)? as usize;
            if d >= 30 {
                return Err("zlib: símbolo de distancia inválido");
            }
            let distancia = BASE_DIST[d] as usize + bits.bit(EXTRA_DIST[d] as u32)? as usize;
            if distancia > salida.len() {
                return Err("zlib: distancia hacia antes del comienzo");
            }
            if salida.len() + largo > limite {
                return Err("zlib: los datos descomprimidos pasan del tamaño esperado");
            }
            let inicio = salida.len() - distancia;
            for i in 0..largo {
                let b = salida[inicio + i];
                salida.push(b);
            }
        }
    }
}

fn adler32(datos: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for trozo in datos.chunks(5552) {
        for &x in trozo {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

/// Descomprime un flujo deflate crudo; deja en `salida` a lo sumo `limite`
/// bytes y devuelve cuántos bytes de entrada usó.
pub fn inflar(entrada: &[u8], salida: &mut Vec<u8>, limite: usize) -> Result<usize, Error> {
    let mut bits = Bits { datos: entrada, pos: 0, acumulado: 0, cuenta: 0 };
    loop {
        let ultimo = bits.bit(1)?;
        let tipo = bits.bit(2)?;
        match tipo {
            0 => {
                bits.alinear();
                if bits.pos + 4 > entrada.len() {
                    return Err("zlib: bloque guardado sin cabecera completa");
                }
                let largo = u16::from_le_bytes([entrada[bits.pos], entrada[bits.pos + 1]]) as usize;
                let negado = u16::from_le_bytes([entrada[bits.pos + 2], entrada[bits.pos + 3]]) as usize;
                if largo != (!negado & 0xFFFF) {
                    return Err("zlib: largo de bloque guardado sin su complemento");
                }
                bits.pos += 4;
                if bits.pos + largo > entrada.len() {
                    return Err("zlib: bloque guardado más largo que la entrada");
                }
                if salida.len() + largo > limite {
                    return Err("zlib: los datos descomprimidos pasan del tamaño esperado");
                }
                salida.extend_from_slice(&entrada[bits.pos..bits.pos + largo]);
                bits.pos += largo;
            }
            1 => {
                let mut largos = [0u8; 288];
                for (i, l) in largos.iter_mut().enumerate() {
                    *l = match i {
                        0..=143 => 8,
                        144..=255 => 9,
                        256..=279 => 7,
                        _ => 8,
                    };
                }
                let lit = Huffman::nuevo(&largos)?;
                let dist = Huffman::nuevo(&[5u8; 30])?;
                bloque_con_codigos(&mut bits, salida, limite, &lit, &dist)?;
            }
            2 => {
                let hlit = bits.bit(5)? as usize + 257;
                let hdist = bits.bit(5)? as usize + 1;
                let hclen = bits.bit(4)? as usize + 4;
                if hlit > 286 || hdist > 30 {
                    return Err("zlib: cantidad de códigos dinámicos inválida");
                }
                let mut largos_cl = [0u8; 19];
                for &i in ORDEN_LARGOS.iter().take(hclen) {
                    largos_cl[i] = bits.bit(3)? as u8;
                }
                let cl = Huffman::nuevo(&largos_cl)?;
                let mut largos = alloc::vec![0u8; hlit + hdist];
                let mut i = 0;
                while i < hlit + hdist {
                    let s = cl.decodificar(&mut bits)?;
                    match s {
                        0..=15 => {
                            largos[i] = s as u8;
                            i += 1;
                        }
                        16 => {
                            if i == 0 {
                                return Err("zlib: repetición sin largo anterior");
                            }
                            let previo = largos[i - 1];
                            let n = 3 + bits.bit(2)? as usize;
                            if i + n > largos.len() {
                                return Err("zlib: repetición de largos fuera de la tabla");
                            }
                            for _ in 0..n {
                                largos[i] = previo;
                                i += 1;
                            }
                        }
                        17 | 18 => {
                            let n = if s == 17 { 3 + bits.bit(3)? as usize } else { 11 + bits.bit(7)? as usize };
                            if i + n > largos.len() {
                                return Err("zlib: repetición de ceros fuera de la tabla");
                            }
                            i += n;
                        }
                        _ => return Err("zlib: símbolo de largo de código inválido"),
                    }
                }
                if largos[256] == 0 {
                    return Err("zlib: falta el código de fin de bloque");
                }
                let lit = Huffman::nuevo(&largos[..hlit])?;
                let dist = Huffman::nuevo(&largos[hlit..])?;
                bloque_con_codigos(&mut bits, salida, limite, &lit, &dist)?;
            }
            _ => return Err("zlib: bloque de tipo reservado"),
        }
        if ultimo == 1 {
            break;
        }
    }
    Ok(bits.pos)
}

/// Descomprime un flujo zlib completo a lo sumo a `limite` bytes y comprueba
/// su suma Adler-32 si está.
pub fn descomprimir(entrada: &[u8], limite: usize) -> Result<Vec<u8>, Error> {
    if entrada.len() < 2 {
        return Err("zlib: flujo de menos de dos bytes");
    }
    let cmf = entrada[0];
    let flg = entrada[1];
    if cmf & 0x0F != 8 || (cmf >> 4) > 7 {
        return Err("zlib: método de compresión que no es deflate");
    }
    if ((cmf as u16) << 8 | flg as u16) % 31 != 0 {
        return Err("zlib: cabecera con la comprobación mal");
    }
    if flg & 0x20 != 0 {
        return Err("zlib: el flujo pide un diccionario");
    }
    let mut salida = Vec::with_capacity(limite);
    let usados = inflar(&entrada[2..], &mut salida, limite)?;
    let fin = 2 + usados;
    if fin + 4 <= entrada.len() {
        let esperado = u32::from_be_bytes([entrada[fin], entrada[fin + 1], entrada[fin + 2], entrada[fin + 3]]);
        if esperado != adler32(&salida) {
            return Err("zlib: la suma Adler-32 no coincide con lo descomprimido");
        }
    }
    Ok(salida)
}
