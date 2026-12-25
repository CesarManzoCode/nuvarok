//! AES-CCM (NIST SP 800-38C, RFC 3610) con un nonce de 13 bytes (largo de dos
//! bytes), la forma que usa 802.11.

use crate::ErrorCripto;
use crate::aes::Aes;

/// Lo más que mide un mensaje: el largo va en dos bytes.
pub const MAXIMO: usize = 65535;

/// Una clave AES-CCM con etiquetas de `etiqueta` bytes.
pub struct Ccm {
    aes: Aes,
    etiqueta: usize,
}

impl Ccm {
    /// `etiqueta`: 4, 6, 8, 10, 12, 14 o 16 bytes.
    pub fn nuevo(clave: &[u8], etiqueta: usize) -> Result<Ccm, ErrorCripto> {
        if !(4..=16).contains(&etiqueta) || etiqueta % 2 != 0 {
            return Err(ErrorCripto::Parametros);
        }
        Ok(Ccm { aes: Aes::nuevo(clave)?, etiqueta })
    }

    fn absorber(&self, x: &mut [u8; 16], datos: &[u8]) {
        for parte in datos.chunks(16) {
            for (x, b) in x.iter_mut().zip(parte) {
                *x ^= b;
            }
            self.aes.cifrar_bloque(x);
        }
    }

    fn mac(&self, nonce: &[u8; 13], aad: &[u8], datos: &[u8]) -> [u8; 16] {
        let mut x = [0u8; 16];
        x[0] = (u8::from(!aad.is_empty()) << 6) | ((((self.etiqueta - 2) / 2) as u8) << 3) | 1;
        x[1..14].copy_from_slice(nonce);
        x[14..].copy_from_slice(&(datos.len() as u16).to_be_bytes());
        self.aes.cifrar_bloque(&mut x);
        if !aad.is_empty() {
            // El primer bloque lleva delante el largo de los datos asociados.
            let mut b = [0u8; 16];
            b[..2].copy_from_slice(&(aad.len() as u16).to_be_bytes());
            let n = aad.len().min(14);
            b[2..2 + n].copy_from_slice(&aad[..n]);
            self.absorber(&mut x, &b);
            self.absorber(&mut x, &aad[n..]);
        }
        self.absorber(&mut x, datos);
        x
    }

    fn bloque(&self, nonce: &[u8; 13], i: u16) -> [u8; 16] {
        let mut a = [0u8; 16];
        a[0] = 1;
        a[1..14].copy_from_slice(nonce);
        a[14..].copy_from_slice(&i.to_be_bytes());
        a
    }

    fn contador(&self, nonce: &[u8; 13], datos: &mut [u8]) {
        let mut n = 1u16;
        for parte in datos.chunks_mut(256) {
            let mut k = [0u8; 256];
            for b in k.as_chunks_mut::<16>().0 {
                *b = self.bloque(nonce, n);
                n = n.wrapping_add(1);
            }
            self.aes.cifrar_bloques(&mut k);
            crate::sumar_flujo(parte, &k);
        }
    }

    fn cerrar(&self, nonce: &[u8; 13], mut mac: [u8; 16]) -> [u8; 16] {
        let mut s = self.bloque(nonce, 0);
        self.aes.cifrar_bloque(&mut s);
        for (m, s) in mac.iter_mut().zip(s) {
            *m ^= s;
        }
        mac
    }

    /// Cifra `datos` en su sitio y devuelve la etiqueta (valen sus primeros
    /// bytes, los que se pidieron al crear). `None` si los datos pasan de
    /// `MAXIMO` o los asociados de 65279 bytes.
    pub fn cifrar(&self, nonce: &[u8; 13], aad: &[u8], datos: &mut [u8]) -> Option<[u8; 16]> {
        if datos.len() > MAXIMO || aad.len() >= 0xff00 {
            return None;
        }
        let mac = self.mac(nonce, aad, datos);
        self.contador(nonce, datos);
        Some(self.cerrar(nonce, mac))
    }

    /// Descifra en su sitio. Si la etiqueta no es la que corresponde borra los
    /// datos y devuelve `false`.
    pub fn descifrar(&self, nonce: &[u8; 13], aad: &[u8], datos: &mut [u8], marca: &[u8]) -> bool {
        if datos.len() > MAXIMO || aad.len() >= 0xff00 || marca.len() != self.etiqueta {
            return false;
        }
        self.contador(nonce, datos);
        let mac = self.cerrar(nonce, self.mac(nonce, aad, datos));
        if crate::igual_constante(&mac[..self.etiqueta], marca) {
            return true;
        }
        crate::borrar(datos);
        false
    }
}
