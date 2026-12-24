//! Descompresión Zstandard (RFC 8878), escrita a partir de la
//! especificación: marcos, bloques crudos, repetidos y comprimidos,
//! literales con Huffman (uno o cuatro flujos, con árbol o repitiendo el
//! anterior), secuencias con FSE (predefinidas, repetidas, comprimidas o
//! reutilizadas), desplazamientos repetidos y la suma xxhash64 del
//! contenido. No admite diccionarios.
//!
//! `marco` y `descomprimir` lo hacen de una vez, en un búfer que tiene todo lo
//! producido (la ventana no limita nada). Quien descomprime en flujo usa
//! `Cabecera` y `bloque_comprimido` y guarda él la ventana.

use alloc::vec;
use alloc::vec::Vec;

use crate::xxhash::Xxhash64;

pub type Error = &'static str;

pub const FIRMA: u32 = 0xFD2F_B528;
pub const BLOQUE_MAXIMO: usize = 128 * 1024;

// ---------------------------------------------------------------------------
// Lectores de bits
// ---------------------------------------------------------------------------

/// Lee bits de adelante hacia atrás (los flujos de Huffman y de secuencias):
/// el último byte lleva una marca (su bit 1 más alto) y los bits se toman
/// desde ahí hacia el comienzo. Más allá del comienzo se leen ceros.
struct BitsAtras<'a> {
    d: &'a [u8],
    /// Bits que quedan por leer (posiciones 0..pos).
    pos: isize,
}

impl<'a> BitsAtras<'a> {
    fn nuevo(d: &'a [u8]) -> Result<BitsAtras<'a>, Error> {
        let ultimo = *d.last().ok_or("zstd: flujo de bits vacío")?;
        if ultimo == 0 {
            return Err("zstd: el flujo de bits no termina con su marca");
        }
        let alto = 7 - ultimo.leading_zeros() as isize;
        Ok(BitsAtras { d, pos: (d.len() as isize - 1) * 8 + alto })
    }

    fn cargar(&self, inicio: usize, n: u32) -> u64 {
        let byte = inicio / 8;
        let corrimiento = inicio % 8;
        let v = match self.d.get(byte..).and_then(|r| r.first_chunk::<8>()) {
            Some(ocho) => u64::from_le_bytes(*ocho),
            // Cerca del final no hay 8 bytes: lo que falta vale cero.
            None => self.d.iter().skip(byte).enumerate().fold(0u64, |v, (i, &b)| v | u64::from(b) << (8 * i)),
        };
        (v >> corrimiento) & ((1u64 << n) - 1)
    }

    fn mirar(&self, n: u32) -> u64 {
        if n == 0 {
            return 0;
        }
        let inicio = self.pos - n as isize;
        if inicio >= 0 {
            self.cargar(inicio as usize, n)
        } else if self.pos <= 0 {
            0
        } else {
            self.cargar(0, self.pos as u32) << (-inicio) as u32
        }
    }

    fn consumir(&mut self, n: u32) {
        self.pos -= n as isize;
    }

    fn leer(&mut self, n: u32) -> u64 {
        let v = self.mirar(n);
        self.consumir(n);
        v
    }
}

/// Lee bits hacia adelante, del bit menos significativo de cada byte.
struct BitsAdelante<'a> {
    d: &'a [u8],
    pos: usize,
}

impl<'a> BitsAdelante<'a> {
    fn mirar(&self, n: u32) -> u32 {
        let mut v: u64 = 0;
        let byte = self.pos / 8;
        for i in 0..5 {
            if byte + i < self.d.len() {
                v |= (self.d[byte + i] as u64) << (8 * i);
            }
        }
        ((v >> (self.pos % 8)) & ((1u64 << n) - 1)) as u32
    }

    fn consumir(&mut self, n: u32) {
        self.pos += n as usize;
    }

    fn leer(&mut self, n: u32) -> u32 {
        let v = self.mirar(n);
        self.consumir(n);
        v
    }
}

// ---------------------------------------------------------------------------
// FSE
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Celda {
    simbolo: u16,
    bits: u8,
    base: u32,
}

#[derive(Clone)]
struct Fse {
    log: u32,
    tabla: Vec<Celda>,
}

fn log2_piso(x: u32) -> u32 {
    31 - x.leading_zeros()
}

impl Fse {
    fn rle(simbolo: u8) -> Fse {
        Fse { log: 0, tabla: vec![Celda { simbolo: simbolo as u16, bits: 0, base: 0 }] }
    }

    fn desde_normalizado(norm: &[i16], log: u32) -> Result<Fse, Error> {
        let tamano = 1usize << log;
        let mut tabla = vec![Celda::default(); tamano];
        let mut alto = tamano as isize - 1;
        let mut siguiente = vec![0u32; norm.len()];
        for (s, &c) in norm.iter().enumerate() {
            if c == -1 {
                if alto < 0 {
                    return Err("zstd: tabla FSE con demasiados símbolos de probabilidad mínima");
                }
                tabla[alto as usize].simbolo = s as u16;
                alto -= 1;
                siguiente[s] = 1;
            } else if c > 0 {
                siguiente[s] = c as u32;
            }
        }
        let paso = (tamano >> 1) + (tamano >> 3) + 3;
        let mascara = tamano - 1;
        let mut pos = 0usize;
        for (s, &c) in norm.iter().enumerate() {
            if c <= 0 {
                continue;
            }
            for _ in 0..c {
                tabla[pos].simbolo = s as u16;
                pos = (pos + paso) & mascara;
                while pos as isize > alto {
                    pos = (pos + paso) & mascara;
                }
            }
        }
        if pos != 0 {
            return Err("zstd: la distribución FSE no llena la tabla");
        }
        for celda in tabla.iter_mut() {
            let s = celda.simbolo as usize;
            let x = siguiente[s];
            if x == 0 {
                return Err("zstd: símbolo FSE sin probabilidad");
            }
            siguiente[s] += 1;
            let bits = log - log2_piso(x);
            celda.bits = bits as u8;
            celda.base = (x << bits).wrapping_sub(tamano as u32);
        }
        Ok(Fse { log, tabla })
    }

    /// Lee una descripción de tabla FSE; devuelve la tabla y los bytes usados.
    fn leer(d: &[u8], max_simbolo: usize, max_log: u32) -> Result<(Fse, usize), Error> {
        if d.is_empty() {
            return Err("zstd: falta la descripción de una tabla FSE");
        }
        let mut b = BitsAdelante { d, pos: 0 };
        let log = b.leer(4) + 5;
        if log > max_log {
            return Err("zstd: precisión de tabla FSE mayor que la permitida");
        }
        let mut restante: i32 = (1 << log) + 1;
        let mut umbral: i32 = 1 << log;
        let mut nbits = log + 1;
        let mut norm: Vec<i16> = Vec::new();
        while restante > 1 {
            if norm.len() > max_simbolo {
                return Err("zstd: tabla FSE con más símbolos de los permitidos");
            }
            let max = (2 * umbral - 1) - restante;
            let bajo = b.mirar(nbits - 1) as i32;
            let mut cuenta;
            if bajo < max {
                cuenta = bajo;
                b.consumir(nbits - 1);
            } else {
                cuenta = b.mirar(nbits) as i32;
                if cuenta >= umbral {
                    cuenta -= max;
                }
                b.consumir(nbits);
            }
            cuenta -= 1;
            restante -= cuenta.abs();
            norm.push(cuenta as i16);
            if cuenta == 0 {
                loop {
                    let r = b.leer(2);
                    for _ in 0..r {
                        norm.push(0);
                    }
                    if r != 3 {
                        break;
                    }
                    if norm.len() > max_simbolo + 1 {
                        return Err("zstd: repetición de ceros fuera de la tabla FSE");
                    }
                }
            }
            while restante < umbral && nbits > 1 {
                nbits -= 1;
                umbral >>= 1;
            }
            if b.pos > d.len() * 8 {
                return Err("zstd: la descripción FSE pasa del final");
            }
        }
        if restante != 1 || norm.len() > max_simbolo + 1 {
            return Err("zstd: distribución FSE que no suma lo que debe");
        }
        let usados = (b.pos + 7) / 8;
        Ok((Fse::desde_normalizado(&norm, log)?, usados))
    }
}

// ---------------------------------------------------------------------------
// Huffman de literales
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Huffman {
    max_bits: u32,
    /// (símbolo, bits) por cada valor de `max_bits` bits.
    tabla: Vec<(u8, u8)>,
}

impl Huffman {
    fn desde_pesos(pesos: &mut Vec<u8>) -> Result<Huffman, Error> {
        let mut suma: u32 = 0;
        for &w in pesos.iter() {
            if w > 11 {
                return Err("zstd: peso de Huffman mayor que 11");
            }
            if w > 0 {
                suma += 1 << (w - 1);
            }
        }
        if suma == 0 {
            return Err("zstd: árbol de Huffman sin pesos");
        }
        let max_bits = log2_piso(suma) + 1;
        if max_bits > 11 {
            return Err("zstd: árbol de Huffman más profundo que 11 bits");
        }
        let resto = (1u32 << max_bits) - suma;
        if !resto.is_power_of_two() {
            return Err("zstd: los pesos de Huffman no completan el árbol");
        }
        pesos.push((log2_piso(resto) + 1) as u8);
        let mut tabla = vec![(0u8, 0u8); 1 << max_bits];
        let mut pos = 0usize;
        for w in 1..=max_bits {
            for (s, &ws) in pesos.iter().enumerate() {
                if ws as u32 == w {
                    let n = 1usize << (w - 1);
                    if pos + n > tabla.len() {
                        return Err("zstd: árbol de Huffman sobrecargado");
                    }
                    for celda in &mut tabla[pos..pos + n] {
                        *celda = (s as u8, (max_bits + 1 - w) as u8);
                    }
                    pos += n;
                }
            }
        }
        if pos != tabla.len() {
            return Err("zstd: árbol de Huffman incompleto");
        }
        Ok(Huffman { max_bits, tabla })
    }

    /// Lee la descripción del árbol; devuelve el árbol y los bytes usados.
    fn leer(d: &[u8]) -> Result<(Huffman, usize), Error> {
        let h = *d.first().ok_or("zstd: falta el árbol de Huffman")? as usize;
        let mut pesos: Vec<u8> = Vec::new();
        let usados;
        if h < 128 {
            if 1 + h > d.len() {
                return Err("zstd: pesos de Huffman más largos que el bloque");
            }
            let datos = &d[1..1 + h];
            let (fse, n) = Fse::leer(datos, 255, 6)?;
            if n >= datos.len() {
                return Err("zstd: pesos de Huffman sin flujo");
            }
            let mut b = BitsAtras::nuevo(&datos[n..])?;
            let mut e1 = b.leer(fse.log) as usize;
            let mut e2 = b.leer(fse.log) as usize;
            loop {
                if pesos.len() >= 255 {
                    return Err("zstd: demasiados pesos de Huffman");
                }
                let c = fse.tabla[e1];
                pesos.push(c.simbolo as u8);
                e1 = c.base as usize + b.leer(c.bits as u32) as usize;
                if b.pos < 0 {
                    pesos.push(fse.tabla[e2].simbolo as u8);
                    break;
                }
                let c = fse.tabla[e2];
                pesos.push(c.simbolo as u8);
                e2 = c.base as usize + b.leer(c.bits as u32) as usize;
                if b.pos < 0 {
                    pesos.push(fse.tabla[e1].simbolo as u8);
                    break;
                }
                if e1 >= fse.tabla.len() || e2 >= fse.tabla.len() {
                    return Err("zstd: estado FSE fuera de la tabla");
                }
            }
            usados = 1 + h;
        } else {
            let n = h - 127;
            let bytes = (n + 1) / 2;
            if 1 + bytes > d.len() {
                return Err("zstd: pesos de Huffman directos más largos que el bloque");
            }
            for i in 0..n {
                let b = d[1 + i / 2];
                pesos.push(if i % 2 == 0 { b >> 4 } else { b & 0xF });
            }
            usados = 1 + bytes;
        }
        Ok((Huffman::desde_pesos(&mut pesos)?, usados))
    }

    fn flujo(&self, d: &[u8], n: usize, salida: &mut Vec<u8>) -> Result<(), Error> {
        let mut b = BitsAtras::nuevo(d)?;
        for _ in 0..n {
            let (s, bits) = self.tabla[b.mirar(self.max_bits) as usize];
            b.consumir(bits as u32);
            salida.push(s);
        }
        if b.pos != 0 {
            return Err("zstd: el flujo de Huffman no termina justo con sus literales");
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tablas de secuencias
// ---------------------------------------------------------------------------

const LL_BASE: [u32; 36] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18, 20, 22, 24, 28, 32, 40, 48, 64, 128, 256, 512, 1024,
    2048, 4096, 8192, 16384, 32768, 65536,
];
const LL_BITS: [u8; 36] =
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
const ML_BASE: [u32; 53] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33,
    34, 35, 37, 39, 41, 43, 47, 51, 59, 67, 83, 99, 131, 259, 515, 1027, 2051, 4099, 8195, 16387, 32771, 65539,
];
const ML_BITS: [u8; 53] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2,
    3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
];
const LL_PREDEF: [i16; 36] =
    [4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1, -1, -1, -1, -1];
const ML_PREDEF: [i16; 53] = [
    1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
];
const OF_PREDEF: [i16; 29] =
    [1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1];

/// Lo que se arrastra de un bloque al siguiente dentro de un marco.
pub struct EstadoMarco {
    huffman: Option<Huffman>,
    ll: Option<Fse>,
    of: Option<Fse>,
    ml: Option<Fse>,
    repetidos: [usize; 3],
}

impl EstadoMarco {
    /// El de un marco que empieza.
    pub fn nuevo() -> EstadoMarco {
        EstadoMarco { huffman: None, ll: None, of: None, ml: None, repetidos: [1, 4, 8] }
    }
}

impl Default for EstadoMarco {
    fn default() -> EstadoMarco {
        EstadoMarco::nuevo()
    }
}

/// La cabecera de un marco, sin su firma.
pub struct Cabecera {
    /// Hasta dónde puede mirar atrás una coincidencia.
    pub ventana: u64,
    /// El tamaño del contenido, si lo declara.
    pub contenido: Option<u64>,
    pub con_suma: bool,
}

impl Cabecera {
    /// Bytes que ocupa la cabecera cuyo primer byte (el descriptor) es `fhd`,
    /// contándolo.
    pub fn largo(fhd: u8) -> usize {
        let unico = (fhd >> 5) & 1 == 1;
        let fcs = match fhd >> 6 {
            0 => usize::from(unico),
            1 => 2,
            2 => 4,
            _ => 8,
        };
        1 + usize::from(!unico) + [0, 1, 2, 4][(fhd & 3) as usize] + fcs
    }

    /// Lee la cabecera de `d`, que mide justo `largo(d[0])`.
    pub fn leer(d: &[u8]) -> Result<Cabecera, Error> {
        let fhd = *d.first().ok_or("zstd: cabecera de marco cortada")?;
        if fhd & 0x08 != 0 {
            return Err("zstd: bit reservado de la cabecera del marco encendido");
        }
        if d.len() < Cabecera::largo(fhd) {
            return Err("zstd: cabecera de marco cortada");
        }
        let unico = (fhd >> 5) & 1 == 1;
        let mut p = 1;
        let mut ventana = 0u64;
        if !unico {
            let w = d[p];
            let base = 1u64 << (10 + (w >> 3));
            ventana = base + base / 8 * u64::from(w & 7);
            p += 1;
        }
        let largo_dic = [0usize, 1, 2, 4][(fhd & 3) as usize];
        if d[p..p + largo_dic].iter().any(|&b| b != 0) {
            return Err("zstd: el marco pide un diccionario");
        }
        p += largo_dic;
        let n = match fhd >> 6 {
            0 => usize::from(unico),
            1 => 2,
            2 => 4,
            _ => 8,
        };
        let mut v = 0u64;
        for i in 0..n {
            v |= u64::from(d[p + i]) << (8 * i);
        }
        if n == 2 {
            v += 256;
        }
        let contenido = (n > 0).then_some(v);
        if unico {
            ventana = v;
        }
        Ok(Cabecera { ventana, contenido, con_suma: (fhd >> 2) & 1 == 1 })
    }
}

fn tabla_secuencia(
    modo: u8,
    d: &[u8],
    p: &mut usize,
    predef: &[i16],
    log_predef: u32,
    max_simbolo: usize,
    max_log: u32,
    tabla: &mut Option<Fse>,
) -> Result<(), Error> {
    match modo {
        0 => *tabla = Some(Fse::desde_normalizado(predef, log_predef)?),
        1 => {
            let s = *d.get(*p).ok_or("zstd: falta el símbolo de una tabla repetida")?;
            if s as usize > max_simbolo {
                return Err("zstd: símbolo repetido fuera de rango");
            }
            *p += 1;
            *tabla = Some(Fse::rle(s));
        }
        2 => {
            let (fse, n) = Fse::leer(&d[*p..], max_simbolo, max_log)?;
            *p += n;
            *tabla = Some(fse);
        }
        _ => {
            if tabla.is_none() {
                return Err("zstd: se pide repetir una tabla de secuencias que no existe");
            }
        }
    }
    Ok(())
}

fn literales(d: &[u8], est: &mut EstadoMarco) -> Result<(Vec<u8>, usize), Error> {
    let b0 = *d.first().ok_or("zstd: bloque sin literales")? as usize;
    let tipo = b0 & 3;
    let formato = (b0 >> 2) & 3;
    let byte = |i: usize| -> Result<usize, Error> { d.get(i).map(|&b| b as usize).ok_or("zstd: cabecera de literales cortada") };
    match tipo {
        0 | 1 => {
            let (regen, h) = match formato {
                0 | 2 => (b0 >> 3, 1),
                1 => ((b0 >> 4) + (byte(1)? << 4), 2),
                _ => ((b0 >> 4) + (byte(1)? << 4) + (byte(2)? << 12), 3),
            };
            if regen > BLOQUE_MAXIMO {
                return Err("zstd: más literales que lo que mide un bloque");
            }
            if tipo == 0 {
                if h + regen > d.len() {
                    return Err("zstd: literales crudos más largos que el bloque");
                }
                Ok((d[h..h + regen].to_vec(), h + regen))
            } else {
                let b = byte(h)? as u8;
                Ok((vec![b; regen], h + 1))
            }
        }
        _ => {
            let (cuatro, regen, comp, h) = match formato {
                0 | 1 => {
                    let v = b0 | (byte(1)? << 8) | (byte(2)? << 16);
                    (formato == 1, (v >> 4) & 0x3FF, (v >> 14) & 0x3FF, 3)
                }
                2 => {
                    let v = b0 | (byte(1)? << 8) | (byte(2)? << 16) | (byte(3)? << 24);
                    (true, (v >> 4) & 0x3FFF, (v >> 18) & 0x3FFF, 4)
                }
                _ => {
                    let v = (b0 as u64)
                        | ((byte(1)? as u64) << 8)
                        | ((byte(2)? as u64) << 16)
                        | ((byte(3)? as u64) << 24)
                        | ((byte(4)? as u64) << 32);
                    (true, ((v >> 4) & 0x3FFFF) as usize, ((v >> 22) & 0x3FFFF) as usize, 5)
                }
            };
            if regen > BLOQUE_MAXIMO {
                return Err("zstd: más literales que lo que mide un bloque");
            }
            if h + comp > d.len() {
                return Err("zstd: literales comprimidos más largos que el bloque");
            }
            let mut datos = &d[h..h + comp];
            if tipo == 2 {
                let (huff, n) = Huffman::leer(datos)?;
                est.huffman = Some(huff);
                datos = &datos[n..];
            }
            let huff = est.huffman.as_ref().ok_or("zstd: literales sin árbol de Huffman previo")?;
            let mut salida = Vec::with_capacity(regen);
            if !cuatro {
                huff.flujo(datos, regen, &mut salida)?;
            } else {
                if datos.len() < 6 {
                    return Err("zstd: falta la tabla de saltos de los cuatro flujos");
                }
                let t1 = datos[0] as usize | (datos[1] as usize) << 8;
                let t2 = datos[2] as usize | (datos[3] as usize) << 8;
                let t3 = datos[4] as usize | (datos[5] as usize) << 8;
                let resto = &datos[6..];
                if t1 + t2 + t3 > resto.len() {
                    return Err("zstd: flujos de literales más largos que el bloque");
                }
                let parte = (regen + 3) / 4;
                if 3 * parte > regen {
                    return Err("zstd: cuatro flujos para muy pocos literales");
                }
                huff.flujo(&resto[..t1], parte, &mut salida)?;
                huff.flujo(&resto[t1..t1 + t2], parte, &mut salida)?;
                huff.flujo(&resto[t1 + t2..t1 + t2 + t3], parte, &mut salida)?;
                huff.flujo(&resto[t1 + t2 + t3..], regen - 3 * parte, &mut salida)?;
            }
            Ok((salida, h + comp))
        }
    }
}

/// Descomprime un bloque comprimido agregando a `salida`, que desde
/// `inicio_marco` tiene lo ya producido por el marco (basta la ventana). Ningún
/// desplazamiento pasa de `ventana` ni `salida` de `limite` bytes.
pub fn bloque_comprimido(
    d: &[u8],
    est: &mut EstadoMarco,
    salida: &mut Vec<u8>,
    inicio_marco: usize,
    ventana: usize,
    limite: usize,
) -> Result<(), Error> {
    let (lits, n) = literales(d, est)?;
    let d = &d[n..];
    let mut p = 0usize;
    let b0 = *d.first().ok_or("zstd: falta la cantidad de secuencias")? as usize;
    p += 1;
    let cantidad = if b0 < 128 {
        b0
    } else if b0 < 255 {
        let b1 = *d.get(1).ok_or("zstd: cantidad de secuencias cortada")? as usize;
        p += 1;
        ((b0 - 128) << 8) + b1
    } else {
        if d.len() < 3 {
            return Err("zstd: cantidad de secuencias cortada");
        }
        p += 2;
        d[1] as usize + ((d[2] as usize) << 8) + 0x7F00
    };
    if cantidad == 0 {
        if salida.len() + lits.len() > limite {
            return Err("zstd: lo descomprimido pasa del tamaño esperado");
        }
        salida.extend_from_slice(&lits);
        return Ok(());
    }
    let modos = *d.get(p).ok_or("zstd: faltan los modos de las secuencias")?;
    p += 1;
    if modos & 3 != 0 {
        return Err("zstd: bits reservados de los modos de secuencias encendidos");
    }
    tabla_secuencia(modos >> 6, d, &mut p, &LL_PREDEF, 6, 35, 9, &mut est.ll)?;
    tabla_secuencia((modos >> 4) & 3, d, &mut p, &OF_PREDEF, 5, 31, 8, &mut est.of)?;
    tabla_secuencia((modos >> 2) & 3, d, &mut p, &ML_PREDEF, 6, 52, 9, &mut est.ml)?;
    if p >= d.len() {
        return Err("zstd: falta el flujo de secuencias");
    }
    let ll = est.ll.as_ref().ok_or("zstd: sin tabla de largos de literales")?;
    let of = est.of.as_ref().ok_or("zstd: sin tabla de desplazamientos")?;
    let ml = est.ml.as_ref().ok_or("zstd: sin tabla de largos de coincidencia")?;
    let mut b = BitsAtras::nuevo(&d[p..])?;
    let mut e_ll = b.leer(ll.log) as usize;
    let mut e_of = b.leer(of.log) as usize;
    let mut e_ml = b.leer(ml.log) as usize;
    let mut pos_lit = 0usize;
    let rep = &mut est.repetidos;
    for i in 0..cantidad {
        if e_ll >= ll.tabla.len() || e_of >= of.tabla.len() || e_ml >= ml.tabla.len() {
            return Err("zstd: estado de secuencias fuera de su tabla");
        }
        let c_ll = ll.tabla[e_ll];
        let c_of = of.tabla[e_of];
        let c_ml = ml.tabla[e_ml];
        let codigo_of = c_of.simbolo as u32;
        if codigo_of > 31 {
            return Err("zstd: código de desplazamiento fuera de rango");
        }
        let valor_of = (1u64 << codigo_of) + b.leer(codigo_of);
        let codigo_ml = c_ml.simbolo as usize;
        let codigo_ll = c_ll.simbolo as usize;
        if codigo_ml >= ML_BASE.len() || codigo_ll >= LL_BASE.len() {
            return Err("zstd: código de largo fuera de rango");
        }
        let largo_ml = ML_BASE[codigo_ml] as usize + b.leer(ML_BITS[codigo_ml] as u32) as usize;
        let largo_ll = LL_BASE[codigo_ll] as usize + b.leer(LL_BITS[codigo_ll] as u32) as usize;
        let desplazamiento = if valor_of > 3 {
            let d = (valor_of - 3) as usize;
            *rep = [d, rep[0], rep[1]];
            d
        } else {
            let indice = valor_of as usize - 1 + if largo_ll == 0 { 1 } else { 0 };
            match indice {
                0 => rep[0],
                1 => {
                    let d = rep[1];
                    *rep = [d, rep[0], rep[2]];
                    d
                }
                2 => {
                    let d = rep[2];
                    *rep = [d, rep[0], rep[1]];
                    d
                }
                _ => {
                    let d = rep[0].wrapping_sub(1);
                    if d == 0 {
                        return Err("zstd: desplazamiento repetido que vale cero");
                    }
                    *rep = [d, rep[0], rep[1]];
                    d
                }
            }
        };
        if i + 1 < cantidad {
            e_ll = c_ll.base as usize + b.leer(c_ll.bits as u32) as usize;
            e_ml = c_ml.base as usize + b.leer(c_ml.bits as u32) as usize;
            e_of = c_of.base as usize + b.leer(c_of.bits as u32) as usize;
        }
        if pos_lit + largo_ll > lits.len() {
            return Err("zstd: la secuencia pide más literales de los que hay");
        }
        if salida.len() + largo_ll + largo_ml > limite {
            return Err("zstd: lo descomprimido pasa del tamaño esperado");
        }
        salida.extend_from_slice(&lits[pos_lit..pos_lit + largo_ll]);
        pos_lit += largo_ll;
        let hechos = salida.len() - inicio_marco;
        if desplazamiento == 0 || desplazamiento > hechos.min(ventana) {
            return Err("zstd: desplazamiento hacia antes del comienzo del marco");
        }
        let desde = salida.len() - desplazamiento;
        // Si la coincidencia se pisa a sí misma, lo copiado es periódico y
        // cada vuelta puede copiar el doble.
        let mut quedan = largo_ml;
        while quedan > 0 {
            let n = quedan.min(salida.len() - desde);
            salida.extend_from_within(desde..desde + n);
            quedan -= n;
        }
    }
    if b.pos != 0 {
        return Err("zstd: el flujo de secuencias no termina justo");
    }
    if salida.len() + (lits.len() - pos_lit) > limite {
        return Err("zstd: lo descomprimido pasa del tamaño esperado");
    }
    salida.extend_from_slice(&lits[pos_lit..]);
    Ok(())
}

/// El tamaño del contenido que declara el marco que empieza en `d`, si lo
/// declara.
pub fn tamano_contenido(d: &[u8]) -> Option<u64> {
    if d.len() < 6 || u32::from_le_bytes([d[0], d[1], d[2], d[3]]) != FIRMA {
        return None;
    }
    let fhd = d[4];
    let fcs = fhd >> 6;
    let unico = (fhd >> 5) & 1 == 1;
    let mut p = 5;
    if !unico {
        p += 1;
    }
    p += [0, 1, 2, 4][(fhd & 3) as usize];
    let n = match fcs {
        0 => {
            if unico {
                1
            } else {
                return None;
            }
        }
        1 => 2,
        2 => 4,
        _ => 8,
    };
    if p + n > d.len() {
        return None;
    }
    let mut v: u64 = 0;
    for i in 0..n {
        v |= (d[p + i] as u64) << (8 * i);
    }
    if n == 2 {
        v += 256;
    }
    Some(v)
}

/// Descomprime el marco que empieza en `d` agregando a `salida` (sin pasar de
/// `limite` bytes en total); devuelve los bytes de entrada que usó.
pub fn marco(d: &[u8], salida: &mut Vec<u8>, limite: usize) -> Result<usize, Error> {
    if d.len() < 4 {
        return Err("zstd: marco de menos de cuatro bytes");
    }
    let firma = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
    if firma & 0xFFFF_FFF0 == 0x184D_2A50 {
        if d.len() < 8 {
            return Err("zstd: marco saltable cortado");
        }
        let n = u32::from_le_bytes([d[4], d[5], d[6], d[7]]) as usize;
        if 8 + n > d.len() {
            return Err("zstd: marco saltable más largo que la entrada");
        }
        return Ok(8 + n);
    }
    if firma != FIRMA {
        return Err("zstd: falta la firma del marco");
    }
    let fhd = *d.get(4).ok_or("zstd: cabecera de marco cortada")?;
    let fin = 4 + Cabecera::largo(fhd);
    let Cabecera { contenido: declarado, con_suma, .. } = Cabecera::leer(d.get(4..fin).unwrap_or(&d[4..]))?;
    let mut p = fin;
    let inicio = salida.len();
    let mut est = EstadoMarco::nuevo();
    loop {
        if p + 3 > d.len() {
            return Err("zstd: cabecera de bloque cortada");
        }
        let cab = d[p] as usize | (d[p + 1] as usize) << 8 | (d[p + 2] as usize) << 16;
        p += 3;
        let ultimo = cab & 1 == 1;
        let tipo = (cab >> 1) & 3;
        let tamano = cab >> 3;
        match tipo {
            0 => {
                if p + tamano > d.len() {
                    return Err("zstd: bloque crudo más largo que la entrada");
                }
                if salida.len() + tamano > limite {
                    return Err("zstd: lo descomprimido pasa del tamaño esperado");
                }
                salida.extend_from_slice(&d[p..p + tamano]);
                p += tamano;
            }
            1 => {
                let b = *d.get(p).ok_or("zstd: bloque repetido sin su byte")?;
                if salida.len() + tamano > limite {
                    return Err("zstd: lo descomprimido pasa del tamaño esperado");
                }
                salida.resize(salida.len() + tamano, b);
                p += 1;
            }
            2 => {
                if tamano > BLOQUE_MAXIMO || p + tamano > d.len() {
                    return Err("zstd: bloque comprimido más largo que la entrada");
                }
                bloque_comprimido(&d[p..p + tamano], &mut est, salida, inicio, usize::MAX, limite)?;
                p += tamano;
            }
            _ => return Err("zstd: bloque de tipo reservado"),
        }
        if ultimo {
            break;
        }
    }
    if let Some(n) = declarado {
        if (salida.len() - inicio) as u64 != n {
            return Err("zstd: el marco no produjo el tamaño que declara");
        }
    }
    if con_suma {
        if p + 4 > d.len() {
            return Err("zstd: falta la suma del contenido");
        }
        let esperada = u32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]);
        let mut x = Xxhash64::nuevo(0);
        x.agregar(&salida[inicio..]);
        if x.terminar() as u32 != esperada {
            return Err("zstd: la suma xxhash64 del contenido no coincide");
        }
        p += 4;
    }
    Ok(p)
}

/// Descomprime los marcos de `d` uno tras otro hasta que se acaben (lo que
/// sigue al último marco puede ser relleno de ceros) y devuelve a lo sumo
/// `limite` bytes.
pub fn descomprimir(d: &[u8], limite: usize) -> Result<Vec<u8>, Error> {
    let mut salida = Vec::with_capacity(limite.min(BLOQUE_MAXIMO * 2));
    let mut p = 0usize;
    let mut marcos = 0;
    while p + 4 <= d.len() {
        if d[p..].iter().all(|&b| b == 0) {
            break;
        }
        let firma = u32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]);
        if firma != FIRMA && firma & 0xFFFF_FFF0 != 0x184D_2A50 {
            if marcos == 0 {
                return Err("zstd: falta la firma del marco");
            }
            break;
        }
        p += marco(&d[p..], &mut salida, limite)?;
        marcos += 1;
        if salida.len() >= limite {
            break;
        }
    }
    if marcos == 0 {
        return Err("zstd: no hay ningún marco");
    }
    Ok(salida)
}
