//! AES-CMAC (NIST SP 800-38B, RFC 4493).

use crate::ErrorCripto;
use crate::aes::Aes;

/// Una clave AES-CMAC de 16, 24 o 32 bytes.
pub struct Cmac {
    aes: Aes,
    k1: [u8; 16],
    k2: [u8; 16],
}

fn doblar(b: [u8; 16]) -> [u8; 16] {
    let n = u128::from_be_bytes(b);
    ((n << 1) ^ (0x87 * (n >> 127))).to_be_bytes()
}

impl Cmac {
    pub fn nuevo(clave: &[u8]) -> Result<Cmac, ErrorCripto> {
        let aes = Aes::nuevo(clave)?;
        let mut l = [0u8; 16];
        aes.cifrar_bloque(&mut l);
        let k1 = doblar(l);
        Ok(Cmac { aes, k1, k2: doblar(k1) })
    }

    /// La etiqueta de la unión de las `partes`.
    pub fn etiqueta(&self, partes: &[&[u8]]) -> [u8; 16] {
        let mut x = [0u8; 16];
        // El último bloque se guarda: solo él lleva subclave.
        let mut b = [0u8; 16];
        let mut n = 0;
        for &byte in partes.iter().copied().flatten() {
            if n == 16 {
                for (x, b) in x.iter_mut().zip(b) {
                    *x ^= b;
                }
                self.aes.cifrar_bloque(&mut x);
                n = 0;
            }
            b[n] = byte;
            n += 1;
        }
        let k = if n == 16 {
            &self.k1
        } else {
            b[n] = 0x80;
            b[n + 1..].fill(0);
            &self.k2
        };
        for ((x, b), k) in x.iter_mut().zip(b).zip(k) {
            *x ^= b ^ k;
        }
        self.aes.cifrar_bloque(&mut x);
        x
    }
}

impl Drop for Cmac {
    fn drop(&mut self) {
        crate::borrar(&mut self.k1);
        crate::borrar(&mut self.k2);
    }
}

/// La etiqueta de `partes` con `clave`, de una vez.
pub fn cmac(clave: &[u8], partes: &[&[u8]]) -> Result<[u8; 16], ErrorCripto> {
    Ok(Cmac::nuevo(clave)?.etiqueta(partes))
}
