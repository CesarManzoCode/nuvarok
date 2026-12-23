//! Verificación de firmas RSA (RFC 8017): PKCS#1 v1.5 y PSS, con módulos de
//! 1024 a 8192 bits. Solo la parte pública.

use alloc::vec;
use alloc::vec::Vec;

use crate::entero::{self, MAXIMO};
use crate::hash::Hash;

/// Una clave pública RSA ya validada.
#[derive(Clone)]
pub struct Publica {
    n: Vec<u64>,
    e: u64,
    bits: usize,
}

fn sin_ceros(mut b: &[u8]) -> &[u8] {
    while let [0, resto @ ..] = b {
        b = resto;
    }
    b
}

/// El prefijo DER de `DigestInfo` de cada resumen.
fn prefijo(h: Hash) -> &'static [u8] {
    match h {
        Hash::Sha1 => &[0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14],
        Hash::Sha224 => &[0x30, 0x2d, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x04, 0x05, 0x00, 0x04, 0x1c],
        Hash::Sha256 => &[0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20],
        Hash::Sha384 => &[0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02, 0x05, 0x00, 0x04, 0x30],
        Hash::Sha512 => &[0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03, 0x05, 0x00, 0x04, 0x40],
    }
}

impl Publica {
    /// Del módulo y el exponente en orden de red. `None` si el módulo es par o
    /// no mide de 1024 a 8192 bits, o el exponente no es impar, mayor que 1 y
    /// de a lo sumo 64 bits.
    pub fn nueva(n: &[u8], e: &[u8]) -> Option<Publica> {
        let n = sin_ceros(n);
        let e = sin_ceros(e);
        let primero = *n.first()?;
        if n.len() > MAXIMO * 8 || e.len() > 8 {
            return None;
        }
        let bits = n.len() * 8 - primero.leading_zeros() as usize;
        let e = e.iter().fold(0u64, |a, &b| (a << 8) | u64::from(b));
        if bits < 1024 || n.last()? & 1 == 0 || e < 3 || e & 1 == 0 {
            return None;
        }
        let mut limbos = vec![0u64; n.len().div_ceil(8)];
        if !entero::de_bytes(n, &mut limbos) {
            return None;
        }
        Some(Publica { n: limbos, e, bits })
    }

    pub fn bits(&self) -> usize {
        self.bits
    }

    /// `firma^e mod n` en tantos bytes como mide el módulo. La firma puede
    /// venir sin sus ceros de adelante.
    fn elevar(&self, firma: &[u8]) -> Option<Vec<u8>> {
        let k = self.bits.div_ceil(8);
        let l = self.n.len();
        if firma.is_empty() || firma.len() > k {
            return None;
        }
        let mut s = vec![0u64; l];
        if !entero::de_bytes(firma, &mut s) || !entero::menor(&s, &self.n) {
            return None;
        }
        let n0 = entero::inverso_negado(self.n[0]);
        let mut r2 = vec![0u64; l];
        entero::cuadrado_de_r(&mut r2, &self.n);
        let mut base = vec![0u64; l];
        entero::montgomery(&mut base, &s, &r2, &self.n, n0);
        let mut x = base.clone();
        let mut t = vec![0u64; l];
        for i in (0..63 - self.e.leading_zeros()).rev() {
            entero::montgomery(&mut t, &x, &x, &self.n, n0);
            x.copy_from_slice(&t);
            if (self.e >> i) & 1 == 1 {
                entero::montgomery(&mut t, &x, &base, &self.n, n0);
                x.copy_from_slice(&t);
            }
        }
        let mut uno = vec![0u64; l];
        uno[0] = 1;
        entero::montgomery(&mut t, &x, &uno, &self.n, n0);
        let mut salida = vec![0u8; k];
        entero::a_bytes(&t, &mut salida);
        Some(salida)
    }

    /// PKCS#1 v1.5: se arma el bloque que debería salir y se compara entero.
    pub fn verificar_pkcs1(&self, h: Hash, resumen: &[u8], firma: &[u8]) -> bool {
        if resumen.len() != h.largo() {
            return false;
        }
        let Some(em) = self.elevar(firma) else { return false };
        let p = prefijo(h);
        let cola = p.len() + resumen.len();
        let Some(relleno) = em.len().checked_sub(cola + 3) else { return false };
        if relleno < 8 {
            return false;
        }
        let mut esperado = vec![0xffu8; em.len()];
        esperado[0] = 0;
        esperado[1] = 1;
        esperado[2 + relleno] = 0;
        esperado[3 + relleno..3 + relleno + p.len()].copy_from_slice(p);
        esperado[3 + relleno + p.len()..].copy_from_slice(resumen);
        esperado == em
    }

    /// PSS con MGF1 del mismo resumen y sal de `sal` bytes.
    pub fn verificar_pss(&self, h: Hash, sal: usize, resumen: &[u8], firma: &[u8]) -> bool {
        let l = h.largo();
        if resumen.len() != l || sal > MAXIMO * 8 {
            return false;
        }
        let Some(m) = self.elevar(firma) else { return false };
        let bits = self.bits - 1;
        let largo = bits.div_ceil(8);
        let Some(ceros) = m.len().checked_sub(largo) else { return false };
        if m[..ceros].iter().any(|&b| b != 0) || largo < l + sal + 2 {
            return false;
        }
        let em = &m[ceros..];
        if em[largo - 1] != 0xbc {
            return false;
        }
        let largo_db = largo - l - 1;
        let (db, resto) = em.split_at(largo_db);
        let esperado = &resto[..l];
        let tapa = 0xffu8 >> (8 * largo - bits);
        if db[0] & !tapa != 0 {
            return false;
        }
        let mut claro = db.to_vec();
        for (i, parte) in claro.chunks_mut(l).enumerate() {
            let mascara = h.resumir(&[esperado, &(i as u32).to_be_bytes()]);
            for (c, m) in parte.iter_mut().zip(mascara) {
                *c ^= m;
            }
        }
        claro[0] &= tapa;
        let ps = largo_db - sal - 1;
        if claro[..ps].iter().any(|&b| b != 0) || claro[ps] != 1 {
            return false;
        }
        h.resumir(&[&[0u8; 8], resumen, &claro[ps + 1..]]) == esperado
    }
}
