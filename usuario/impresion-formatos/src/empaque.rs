//! Las compresiones por corridas que comparten varios lenguajes.

use alloc::vec::Vec;

/// PackBits (TIFF): un byte `n` de 0 a 127 anuncia `n + 1` bytes tal cual; de 129 a
/// 255, el byte siguiente repetido `257 - n` veces. Sirve a PCL 5 (modo 2), PCL XL
/// (RLE), ESC/P2 (`ESC . 1`) y al `RunLengthDecode` de PostScript y PDF (que además
/// pide cerrar con 128).
pub fn packbits(datos: &[u8], salida: &mut Vec<u8>) {
    let mut i = 0;
    while let Some(&primero) = datos.get(i) {
        let mut n = 1;
        while n < 128 && datos.get(i + n) == Some(&primero) {
            n += 1;
        }
        if n >= 2 {
            salida.push((257 - n) as u8);
            salida.push(primero);
            i += n;
            continue;
        }
        // Literales hasta donde empiece una corrida de tres o más.
        let inicio = i;
        while i < datos.len() && i - inicio < 128 {
            if datos.get(i + 1) == datos.get(i) && datos.get(i + 2) == datos.get(i) {
                break;
            }
            i += 1;
        }
        let tramo = &datos[inicio..i];
        salida.push((tramo.len() - 1) as u8);
        salida.extend_from_slice(tramo);
    }
}

/// El ASCII85 de PostScript y PDF, por tramos.
#[derive(Default)]
pub struct Ascii85 {
    resto: [u8; 4],
    n: usize,
    columna: usize,
}

impl Ascii85 {
    pub fn escribir(&mut self, datos: &[u8], salida: &mut Vec<u8>) {
        for &b in datos {
            self.resto[self.n] = b;
            self.n += 1;
            if self.n == 4 {
                let v = u32::from_be_bytes(self.resto);
                if v == 0 {
                    self.poner(b"z", salida);
                } else {
                    let cinco = cinco(v);
                    self.poner(&cinco, salida);
                }
                self.n = 0;
            }
        }
    }

    /// Vacía lo que quede y cierra con `~>`.
    pub fn terminar(&mut self, salida: &mut Vec<u8>) {
        if self.n > 0 {
            let mut c = [0u8; 4];
            c[..self.n].copy_from_slice(&self.resto[..self.n]);
            let cinco = cinco(u32::from_be_bytes(c));
            let n = self.n;
            self.poner(&cinco[..n + 1], salida);
        }
        salida.extend_from_slice(b"~>\n");
        self.n = 0;
        self.columna = 0;
    }

    fn poner(&mut self, letras: &[u8], salida: &mut Vec<u8>) {
        salida.extend_from_slice(letras);
        self.columna += letras.len();
        if self.columna >= 75 {
            salida.push(b'\n');
            self.columna = 0;
        }
    }
}

fn cinco(mut v: u32) -> [u8; 5] {
    let mut c = [0u8; 5];
    for x in c.iter_mut().rev() {
        *x = (v % 85) as u8 + b'!';
        v /= 85;
    }
    c
}
