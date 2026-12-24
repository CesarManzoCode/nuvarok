//! Descompresión zlib (RFC 1950) con deflate (RFC 1951), escrita a partir de
//! las especificaciones. `Inflador` descomprime por tramos: pide los bytes de
//! uno en uno y para cuando la salida llega a donde se le dijo; `inflar` y
//! `descomprimir` lo corren de una vez.

use alloc::vec::Vec;

/// Por qué no se pudo descomprimir.
pub type Error = &'static str;

struct Bits {
    acumulado: u32,
    cuenta: u32,
}

impl Bits {
    fn bit(&mut self, fuente: &mut impl FnMut() -> Option<u8>, n: u32) -> Result<u32, Error> {
        while self.cuenta < n {
            self.cargar(fuente)?;
        }
        let v = if n == 32 { self.acumulado } else { self.acumulado & ((1u32 << n) - 1) };
        self.acumulado = if n == 32 { 0 } else { self.acumulado >> n };
        self.cuenta -= n;
        Ok(v)
    }

    fn cargar(&mut self, fuente: &mut impl FnMut() -> Option<u8>) -> Result<(), Error> {
        let b = fuente().ok_or("zlib: el flujo comprimido se acaba antes de tiempo")?;
        self.acumulado |= (b as u32) << self.cuenta;
        self.cuenta += 8;
        Ok(())
    }

    fn alinear(&mut self) {
        self.acumulado = 0;
        self.cuenta = 0;
    }
}

/// Los códigos de hasta estos bits se resuelven con una consulta.
const BITS_TABLA: u32 = 9;

/// Código de Huffman canónico: cuántos códigos hay de cada largo y los
/// símbolos ordenados por código.
struct Huffman {
    cuenta: [u16; 16],
    simbolos: Vec<u16>,
    /// Por cada valor de los próximos `BITS_TABLA` bits, `símbolo << 4 | largo`
    /// del código con que empiezan; 0 si ninguno corto.
    rapida: Vec<u16>,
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
        // El primer código de cada largo.
        let mut siguiente = [0u16; 16];
        for l in 1..16 {
            siguiente[l] = (siguiente[l - 1] + cuenta[l - 1]) << 1;
        }
        let mut simbolos = alloc::vec![0u16; largos.len()];
        let mut rapida = alloc::vec![0u16; 1 << BITS_TABLA];
        for (s, &l) in largos.iter().enumerate() {
            if l != 0 {
                simbolos[desp[l as usize] as usize] = s as u16;
                desp[l as usize] += 1;
                if u32::from(l) <= BITS_TABLA {
                    let codigo = siguiente[l as usize];
                    siguiente[l as usize] += 1;
                    // En el flujo el código llega con su primer bit abajo.
                    let mut i = usize::from(codigo.reverse_bits() >> (16 - l));
                    while i < rapida.len() {
                        rapida[i] = (s as u16) << 4 | u16::from(l);
                        i += 1 << l;
                    }
                }
            }
        }
        Ok(Huffman { cuenta, simbolos, rapida })
    }

    fn decodificar(&self, bits: &mut Bits, fuente: &mut impl FnMut() -> Option<u8>) -> Result<u16, Error> {
        // Solo se pide otro byte si el código no cabe en los bits que ya hay:
        // así no se lee nada más allá del final del flujo.
        loop {
            let e = self.rapida[bits.acumulado as usize & ((1 << BITS_TABLA) - 1)];
            let largo = u32::from(e & 15);
            if largo != 0 && largo <= bits.cuenta {
                bits.acumulado >>= largo;
                bits.cuenta -= largo;
                return Ok(e >> 4);
            }
            if bits.cuenta >= BITS_TABLA {
                break;
            }
            bits.cargar(fuente)?;
        }
        // Un código largo o inválido, bit a bit.
        let mut codigo: i32 = 0;
        let mut primero: i32 = 0;
        let mut indice: i32 = 0;
        for l in 1..16 {
            codigo |= bits.bit(fuente, 1)? as i32;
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

fn codigos_fijos() -> Result<(Huffman, Huffman), Error> {
    let mut largos = [0u8; 288];
    for (i, l) in largos.iter_mut().enumerate() {
        *l = match i {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    Ok((Huffman::nuevo(&largos)?, Huffman::nuevo(&[5u8; 30])?))
}

fn codigos_dinamicos(bits: &mut Bits, fuente: &mut impl FnMut() -> Option<u8>) -> Result<(Huffman, Huffman), Error> {
    let hlit = bits.bit(fuente, 5)? as usize + 257;
    let hdist = bits.bit(fuente, 5)? as usize + 1;
    let hclen = bits.bit(fuente, 4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err("zlib: cantidad de códigos dinámicos inválida");
    }
    let mut largos_cl = [0u8; 19];
    for &i in ORDEN_LARGOS.iter().take(hclen) {
        largos_cl[i] = bits.bit(fuente, 3)? as u8;
    }
    let cl = Huffman::nuevo(&largos_cl)?;
    let mut largos = alloc::vec![0u8; hlit + hdist];
    let mut i = 0;
    while i < hlit + hdist {
        let s = cl.decodificar(bits, fuente)?;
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
                let n = 3 + bits.bit(fuente, 2)? as usize;
                if i + n > largos.len() {
                    return Err("zlib: repetición de largos fuera de la tabla");
                }
                for _ in 0..n {
                    largos[i] = previo;
                    i += 1;
                }
            }
            17 | 18 => {
                let n = if s == 17 { 3 + bits.bit(fuente, 3)? as usize } else { 11 + bits.bit(fuente, 7)? as usize };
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
    Ok((Huffman::nuevo(&largos[..hlit])?, Huffman::nuevo(&largos[hlit..])?))
}

enum Estado {
    Cabecera,
    /// Bytes que faltan del bloque guardado.
    Guardado(usize),
    Codigos(Huffman, Huffman),
    Fin,
}

/// Un flujo deflate a medio descomprimir.
pub struct Inflador {
    bits: Bits,
    estado: Estado,
    ultimo: bool,
}

impl Default for Inflador {
    fn default() -> Inflador {
        Inflador::nuevo()
    }
}

impl Inflador {
    pub fn nuevo() -> Inflador {
        Inflador { bits: Bits { acumulado: 0, cuenta: 0 }, estado: Estado::Cabecera, ultimo: false }
    }

    /// Descomprime hasta que `salida` llegue a `hasta` bytes (puede pasarse en
    /// lo que mide una coincidencia o un bloque guardado, 64 KiB) o termine el
    /// flujo; devuelve `true` si terminó. En `salida` tienen que seguir los
    /// últimos 32 KiB producidos. Nunca la deja pasar de `limite`.
    pub fn producir(
        &mut self,
        fuente: &mut impl FnMut() -> Option<u8>,
        salida: &mut Vec<u8>,
        hasta: usize,
        limite: usize,
    ) -> Result<bool, Error> {
        loop {
            match &mut self.estado {
                Estado::Fin => return Ok(true),
                _ if salida.len() >= hasta => return Ok(false),
                Estado::Cabecera => {
                    self.ultimo = self.bits.bit(fuente, 1)? == 1;
                    self.estado = match self.bits.bit(fuente, 2)? {
                        0 => {
                            self.bits.alinear();
                            let mut c = [0u8; 4];
                            for b in &mut c {
                                *b = fuente().ok_or("zlib: bloque guardado sin cabecera completa")?;
                            }
                            let largo = u16::from_le_bytes([c[0], c[1]]) as usize;
                            let negado = u16::from_le_bytes([c[2], c[3]]) as usize;
                            if largo != (!negado & 0xFFFF) {
                                return Err("zlib: largo de bloque guardado sin su complemento");
                            }
                            if salida.len() + largo > limite {
                                return Err("zlib: los datos descomprimidos pasan del tamaño esperado");
                            }
                            Estado::Guardado(largo)
                        }
                        1 => {
                            let (lit, dist) = codigos_fijos()?;
                            Estado::Codigos(lit, dist)
                        }
                        2 => {
                            let (lit, dist) = codigos_dinamicos(&mut self.bits, fuente)?;
                            Estado::Codigos(lit, dist)
                        }
                        _ => return Err("zlib: bloque de tipo reservado"),
                    };
                }
                Estado::Guardado(falta) => {
                    for _ in 0..*falta {
                        salida.push(fuente().ok_or("zlib: bloque guardado más largo que la entrada")?);
                    }
                    self.terminar_bloque();
                }
                Estado::Codigos(lit, dist) => {
                    let s = lit.decodificar(&mut self.bits, fuente)?;
                    if s < 256 {
                        if salida.len() >= limite {
                            return Err("zlib: los datos descomprimidos pasan del tamaño esperado");
                        }
                        salida.push(s as u8);
                    } else if s == 256 {
                        self.terminar_bloque();
                    } else {
                        let s = (s - 257) as usize;
                        if s >= 29 {
                            return Err("zlib: símbolo de largo inválido");
                        }
                        let largo = BASE_LARGO[s] as usize + self.bits.bit(fuente, EXTRA_LARGO[s] as u32)? as usize;
                        let d = dist.decodificar(&mut self.bits, fuente)? as usize;
                        if d >= 30 {
                            return Err("zlib: símbolo de distancia inválido");
                        }
                        let distancia = BASE_DIST[d] as usize + self.bits.bit(fuente, EXTRA_DIST[d] as u32)? as usize;
                        if distancia > salida.len() {
                            return Err("zlib: distancia hacia antes del comienzo");
                        }
                        if salida.len() + largo > limite {
                            return Err("zlib: los datos descomprimidos pasan del tamaño esperado");
                        }
                        let inicio = salida.len() - distancia;
                        // Si la coincidencia se pisa a sí misma, lo copiado
                        // es periódico y cada vuelta puede copiar el doble.
                        let mut quedan = largo;
                        while quedan > 0 {
                            let n = quedan.min(salida.len() - inicio);
                            salida.extend_from_within(inicio..inicio + n);
                            quedan -= n;
                        }
                    }
                }
            }
        }
    }

    fn terminar_bloque(&mut self) {
        self.estado = if self.ultimo { Estado::Fin } else { Estado::Cabecera };
    }
}

pub fn adler32(datos: &[u8]) -> u32 {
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
    let mut pos = 0usize;
    let mut fuente = || {
        let b = entrada.get(pos).copied();
        pos += usize::from(b.is_some());
        b
    };
    Inflador::nuevo().producir(&mut fuente, salida, usize::MAX, limite)?;
    Ok(pos)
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
