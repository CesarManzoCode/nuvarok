//! Lo que el emparejamiento pide y `cripto` no trae: generar una clave RSA de
//! 2048 bits (e = 65537) y firmar con ella (RFC 8017, PKCS #1 v1.5, SHA-256).
//! La clave vive lo que el módulo; la aritmética no es de tiempo constante.

use alloc::vec;
use alloc::vec::Vec;

use biblioteca::llamada::azar_obtener;
use controlador::Fallo;

const E: u64 = 65537;
/// Limbos de cada primo (1024 bits).
const LIMBOS: usize = 16;
/// Rondas de Miller-Rabin: de sobra para candidatos al azar de 1024 bits.
const RONDAS: usize = 8;
/// Antes de rendirse; se espera un primo cada ~355 impares.
const INTENTOS: usize = 20_000;

pub struct Clave {
    n: Vec<u64>,
    d: Vec<u64>,
}

/// Un número como limbos de 64 bits, el menos significativo primero.
fn menor(a: &[u64], b: &[u64]) -> bool {
    a.iter().rev().zip(b.iter().rev()).find(|(x, y)| x != y).is_some_and(|(x, y)| x < y)
}

fn restar(a: &mut [u64], b: &[u64]) {
    let mut prestamo = false;
    for (x, &y) in a.iter_mut().zip(b) {
        let (r, p1) = x.overflowing_sub(y);
        let (r, p2) = r.overflowing_sub(u64::from(prestamo));
        *x = r;
        prestamo = p1 | p2;
    }
}

fn multiplicar(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut r = vec![0u64; a.len() + b.len()];
    for (i, &x) in a.iter().enumerate() {
        let mut acarreo = 0u128;
        for (j, &y) in b.iter().enumerate() {
            let v = u128::from(x) * u128::from(y) + u128::from(r[i + j]) + acarreo;
            r[i + j] = v as u64;
            acarreo = v >> 64;
        }
        r[i + b.len()] = acarreo as u64;
    }
    r
}

fn resto_chico(a: &[u64], m: u64) -> u64 {
    a.iter().rev().fold(0u128, |r, &l| (r << 64 | u128::from(l)) % u128::from(m.max(1))) as u64
}

/// Aritmética de Montgomery módulo un impar.
struct Mont<'a> {
    n: &'a [u64],
    /// -n⁻¹ mod 2⁶⁴.
    inv: u64,
    /// R² mod n.
    r2: Vec<u64>,
}

impl<'a> Mont<'a> {
    fn nuevo(n: &'a [u64]) -> Mont<'a> {
        let n0 = n.first().copied().unwrap_or(1);
        let mut inv = 1u64;
        // Newton: cada paso dobla los bits correctos.
        for _ in 0..6 {
            inv = inv.wrapping_mul(2u64.wrapping_sub(n0.wrapping_mul(inv)));
        }
        let mut r2 = vec![0u64; n.len()];
        if let Some(p) = r2.first_mut() {
            *p = 1;
        }
        for _ in 0..n.len() * 128 {
            let mut acarreo = 0;
            for l in &mut r2 {
                let sale = *l >> 63;
                *l = *l << 1 | acarreo;
                acarreo = sale;
            }
            if acarreo != 0 || !menor(&r2, n) {
                restar(&mut r2, n);
            }
        }
        Mont { n, inv: inv.wrapping_neg(), r2 }
    }

    /// a·b·R⁻¹ mod n.
    fn por(&self, a: &[u64], b: &[u64]) -> Vec<u64> {
        let k = self.n.len();
        let mut t = vec![0u64; k + 2];
        for &x in a {
            let mut c = 0u128;
            for j in 0..k {
                let v = u128::from(x) * u128::from(b[j]) + u128::from(t[j]) + c;
                t[j] = v as u64;
                c = v >> 64;
            }
            let v = u128::from(t[k]) + c;
            t[k] = v as u64;
            t[k + 1] = (v >> 64) as u64;
            let m = t[0].wrapping_mul(self.inv);
            let mut c = (u128::from(m) * u128::from(self.n[0]) + u128::from(t[0])) >> 64;
            for j in 1..k {
                let v = u128::from(m) * u128::from(self.n[j]) + u128::from(t[j]) + c;
                t[j - 1] = v as u64;
                c = v >> 64;
            }
            let v = u128::from(t[k]) + c;
            t[k - 1] = v as u64;
            t[k] = t[k + 1].wrapping_add((v >> 64) as u64);
        }
        let sobra = t[k] != 0;
        t.truncate(k);
        if sobra || !menor(&t, self.n) {
            restar(&mut t, self.n);
        }
        t
    }

    /// base^exponente mod n, con base < n.
    fn elevar(&self, base: &[u64], exponente: &[u64]) -> Vec<u64> {
        let mut uno = vec![0u64; self.n.len()];
        if let Some(p) = uno.first_mut() {
            *p = 1;
        }
        let b = self.por(base, &self.r2);
        let mut r = self.por(&uno, &self.r2);
        for &l in exponente.iter().rev() {
            for bit in (0..64).rev() {
                r = self.por(&r, &r);
                if l >> bit & 1 != 0 {
                    r = self.por(&r, &b);
                }
            }
        }
        self.por(&r, &uno)
    }
}

fn al_azar(destino: &mut [u64]) -> Result<(), Fallo> {
    let mut b = vec![0u8; destino.len() * 8];
    azar_obtener(&mut b).map_err(|e| Fallo::sistema("pedir azar para la clave", e))?;
    for (l, c) in destino.iter_mut().zip(b.chunks_exact(8)) {
        *l = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
    }
    Ok(())
}

/// Miller-Rabin (FIPS 186-4, C.3.1) sobre un impar grande.
fn probable_primo(n: &[u64]) -> Result<bool, Fallo> {
    let mut n1 = n.to_vec();
    if let Some(p) = n1.first_mut() {
        *p &= !1;
    }
    // n - 1 = 2^s · d.
    let s: usize = {
        let mut s = 0;
        for &l in &n1 {
            if l != 0 {
                s += l.trailing_zeros() as usize;
                break;
            }
            s += 64;
        }
        s
    };
    let mut d = n1.clone();
    for _ in 0..s {
        let mut acarreo = 0;
        for l in d.iter_mut().rev() {
            let sale = *l & 1;
            *l = *l >> 1 | acarreo << 63;
            acarreo = sale;
        }
    }
    let m = Mont::nuevo(n);
    let mut uno = vec![0u64; n.len()];
    uno[0] = 1;
    for _ in 0..RONDAS {
        let mut a = vec![0u64; n.len()];
        al_azar(&mut a)?;
        // Por debajo del bit alto de n, y al menos 2.
        if let Some(alto) = a.last_mut() {
            *alto >>= 1;
        }
        a[0] |= 2;
        let mut x = m.elevar(&a, &d);
        if x == uno || x == n1 {
            continue;
        }
        let mut pasa = false;
        for _ in 1..s {
            let xm = m.por(&x, &m.r2);
            x = m.por(&m.por(&xm, &xm), &uno);
            if x == n1 {
                pasa = true;
                break;
            }
        }
        if !pasa {
            return Ok(false);
        }
    }
    Ok(true)
}

fn primo() -> Result<Vec<u64>, Fallo> {
    let chicos: Vec<u64> = (3..2000u64).step_by(2).filter(|&p| (3..p).step_by(2).take_while(|q| q * q <= p).all(|q| p % q != 0)).collect();
    for _ in 0..INTENTOS {
        let mut c = vec![0u64; LIMBOS];
        al_azar(&mut c)?;
        c[0] |= 1;
        // Los dos bits altos, para que el producto tenga sus 2048.
        c[LIMBOS - 1] |= 3 << 62;
        // p - 1 no puede compartir factor con e.
        if chicos.iter().any(|&p| resto_chico(&c, p) == 0) || resto_chico(&c, E) == 1 {
            continue;
        }
        if probable_primo(&c)? {
            return Ok(c);
        }
    }
    Err(Fallo::protocolo("no salió un primo para la clave RSA: el azar del sistema no sirve"))
}

/// a⁻¹ mod m para números chicos (Euclides extendido).
fn inverso(a: u64, m: u64) -> u64 {
    let (mut t, mut nt, mut r, mut nr) = (0i64, 1i64, m as i64, a as i64);
    while nr != 0 {
        let q = r / nr;
        (t, nt) = (nt, t - q * nt);
        (r, nr) = (nr, r - q * nr);
    }
    t.rem_euclid(m as i64) as u64
}

impl Clave {
    pub fn generar() -> Result<Clave, Fallo> {
        let p = primo()?;
        let mut q = primo()?;
        while q == p {
            q = primo()?;
        }
        let n = multiplicar(&p, &q);
        let (mut p1, mut q1) = (p, q);
        p1[0] &= !1;
        q1[0] &= !1;
        let phi = multiplicar(&p1, &q1);
        // d = (1 + k·phi) / e, con k = -phi⁻¹ mod e.
        let k = (E - inverso(resto_chico(&phi, E), E)) % E;
        let mut t = multiplicar(&phi, &[k]);
        for l in &mut t {
            let (v, acarreo) = l.overflowing_add(1);
            *l = v;
            if !acarreo {
                break;
            }
        }
        let mut r = 0u128;
        for l in t.iter_mut().rev() {
            let v = r << 64 | u128::from(*l);
            *l = (v / u128::from(E)) as u64;
            r = v % u128::from(E);
        }
        t.truncate(n.len());
        Ok(Clave { n, d: t })
    }

    /// `RSAPublicKey` en DER (RFC 8017, A.1.1).
    pub fn publica_der(&self) -> Vec<u8> {
        let n: Vec<u8> = self.n.iter().rev().flat_map(|l| l.to_be_bytes()).collect();
        let mut c = crate::cert::entero(&n);
        c.extend(crate::cert::entero(&[0x01, 0x00, 0x01]));
        crate::cert::der(0x30, &c)
    }

    pub fn firmar_sha256(&self, mensaje: &[u8]) -> Vec<u8> {
        // EMSA-PKCS1-v1_5 (RFC 8017, 9.2).
        const PREFIJO: [u8; 19] = [
            0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20,
        ];
        let largo = self.n.len() * 8;
        let mut em = vec![0xffu8; largo];
        em[0] = 0;
        em[1] = 1;
        let cola = largo - PREFIJO.len() - 32;
        em[cola - 1] = 0;
        em[cola..cola + PREFIJO.len()].copy_from_slice(&PREFIJO);
        em[cola + PREFIJO.len()..].copy_from_slice(&cripto::sha256(mensaje));
        let m: Vec<u64> = em.rchunks(8).map(|c| c.iter().fold(0, |v, &b| v << 8 | u64::from(b))).collect();
        let s = Mont::nuevo(&self.n).elevar(&m, &self.d);
        s.iter().rev().flat_map(|l| l.to_be_bytes()).collect()
    }
}
