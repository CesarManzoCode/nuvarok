//! Aritmética modular de enteros grandes para las firmas y las curvas: limbos
//! de 64 bits, del menos significativo al más, y multiplicación de Montgomery.
//! Todo tarda lo mismo sea cual sea el valor (no el largo).

/// Los limbos del módulo más grande (RSA de 8192 bits).
pub(crate) const MAXIMO: usize = 128;

/// Pone en `salida` el número en orden de red de `bytes`; `false` si no cabe.
pub(crate) fn de_bytes(bytes: &[u8], salida: &mut [u64]) -> bool {
    salida.fill(0);
    for (i, &b) in bytes.iter().rev().enumerate() {
        match salida.get_mut(i / 8) {
            Some(l) => *l |= u64::from(b) << (8 * (i % 8)),
            None if b != 0 => return false,
            None => {}
        }
    }
    true
}

/// Escribe `n` en orden de red llenando `salida` (lo que no cabe se pierde).
pub(crate) fn a_bytes(n: &[u64], salida: &mut [u8]) {
    for (i, b) in salida.iter_mut().rev().enumerate() {
        *b = n.get(i / 8).map_or(0, |l| (l >> (8 * (i % 8))) as u8);
    }
}

pub(crate) fn es_cero(a: &[u64]) -> bool {
    core::hint::black_box(a.iter().fold(0, |x, &l| x | l)) == 0
}

/// Suma `b` a `a` y devuelve el acarreo.
fn sumar(a: &mut [u64], b: &[u64]) -> u64 {
    let mut c = false;
    for (a, &b) in a.iter_mut().zip(b) {
        let (x, c1) = a.overflowing_add(b);
        let (x, c2) = x.overflowing_add(u64::from(c));
        *a = x;
        c = c1 | c2;
    }
    u64::from(c)
}

/// Resta `b` de `a` y devuelve el préstamo.
fn restar(a: &mut [u64], b: &[u64]) -> u64 {
    let mut c = false;
    for (a, &b) in a.iter_mut().zip(b) {
        let (x, c1) = a.overflowing_sub(b);
        let (x, c2) = x.overflowing_sub(u64::from(c));
        *a = x;
        c = c1 | c2;
    }
    u64::from(c)
}

pub(crate) fn menor(a: &[u64], b: &[u64]) -> bool {
    let mut c = false;
    for (&a, &b) in a.iter().zip(b) {
        let (x, c1) = a.overflowing_sub(b);
        let (_, c2) = x.overflowing_sub(u64::from(c));
        c = c1 | c2;
    }
    c
}

/// Copia `b` en `a` si `elegir` es 1 (y no la toca si es 0).
pub(crate) fn elegir(a: &mut [u64], b: &[u64], elegir: u64) {
    let m = 0u64.wrapping_sub(core::hint::black_box(elegir));
    for (a, &b) in a.iter_mut().zip(b) {
        *a ^= m & (*a ^ b);
    }
}

/// Deja `a` (con su acarreo `alto`) por debajo de `m`, si era menor que `2m`.
fn reducir_una_vez(a: &mut [u64], alto: u64, m: &[u64]) {
    let mut r = [0u64; MAXIMO];
    let r = &mut r[..a.len()];
    r.copy_from_slice(a);
    let prestamo = restar(r, m);
    elegir(a, r, alto | (1 - prestamo));
}

pub(crate) fn suma_mod(a: &mut [u64], b: &[u64], m: &[u64]) {
    let c = sumar(a, b);
    reducir_una_vez(a, c, m);
}

pub(crate) fn resta_mod(a: &mut [u64], b: &[u64], m: &[u64]) {
    let prestamo = restar(a, b);
    let mut r = [0u64; MAXIMO];
    let r = &mut r[..a.len()];
    r.copy_from_slice(a);
    sumar(r, m);
    elegir(a, r, prestamo);
}

/// `-m^-1` módulo 2^64, para `m` impar.
pub(crate) fn inverso_negado(m0: u64) -> u64 {
    let mut x = m0;
    for _ in 0..6 {
        x = x.wrapping_mul(2u64.wrapping_sub(m0.wrapping_mul(x)));
    }
    x.wrapping_neg()
}

/// `r = a·b·R^-1 mod m`, con `R = 2^(64·n)`. Pide `a·b < m·R`, `m` impar y de
/// a lo sumo `MAXIMO` limbos, todos del mismo largo.
pub(crate) fn montgomery(r: &mut [u64], a: &[u64], b: &[u64], m: &[u64], n0: u64) {
    let n = m.len();
    let mut t = [0u64; MAXIMO + 2];
    let t = &mut t[..n + 2];
    for &bi in &b[..n] {
        let mut c = 0u64;
        for (t, &aj) in t.iter_mut().zip(&a[..n]) {
            let s = u128::from(*t) + u128::from(aj) * u128::from(bi) + u128::from(c);
            *t = s as u64;
            c = (s >> 64) as u64;
        }
        let (s, c1) = t[n].overflowing_add(c);
        t[n] = s;
        t[n + 1] = u64::from(c1);
        let q = t[0].wrapping_mul(n0);
        let s = u128::from(t[0]) + u128::from(q) * u128::from(m[0]);
        let mut c = (s >> 64) as u64;
        for j in 1..n {
            let s = u128::from(t[j]) + u128::from(q) * u128::from(m[j]) + u128::from(c);
            t[j - 1] = s as u64;
            c = (s >> 64) as u64;
        }
        let (s, c1) = t[n].overflowing_add(c);
        t[n - 1] = s;
        t[n] = t[n + 1] + u64::from(c1);
    }
    let r = &mut r[..n];
    r.copy_from_slice(&t[..n]);
    reducir_una_vez(r, t[n], m);
}

/// `R^2 mod m`, doblando desde 1.
pub(crate) fn cuadrado_de_r(r: &mut [u64], m: &[u64]) {
    r.fill(0);
    if let Some(x) = r.first_mut() {
        *x = 1;
    }
    let mut copia = [0u64; MAXIMO];
    for _ in 0..128 * m.len() {
        copia[..m.len()].copy_from_slice(r);
        suma_mod(r, &copia[..m.len()], m);
    }
}

/// Un módulo impar de `N` limbos. Los valores «en Montgomery» van por `R`.
#[derive(Clone, Copy)]
pub(crate) struct Modulo<const N: usize> {
    pub m: [u64; N],
    n0: u64,
    r2: [u64; N],
    /// El 1 en Montgomery.
    pub uno: [u64; N],
}

impl<const N: usize> Modulo<N> {
    pub fn nuevo(m: [u64; N]) -> Modulo<N> {
        let n0 = inverso_negado(m[0]);
        let mut r2 = [0u64; N];
        cuadrado_de_r(&mut r2, &m);
        let mut x = Modulo { m, n0, r2, uno: [0; N] };
        let mut u = [0u64; N];
        u[0] = 1;
        x.uno = x.entrar(&u);
        x
    }

    pub fn mul(&self, a: &[u64; N], b: &[u64; N]) -> [u64; N] {
        let mut r = [0u64; N];
        montgomery(&mut r, a, b, &self.m, self.n0);
        r
    }

    pub fn suma(&self, a: &[u64; N], b: &[u64; N]) -> [u64; N] {
        let mut r = *a;
        suma_mod(&mut r, b, &self.m);
        r
    }

    pub fn resta(&self, a: &[u64; N], b: &[u64; N]) -> [u64; N] {
        let mut r = *a;
        resta_mod(&mut r, b, &self.m);
        r
    }

    /// A Montgomery, reduciendo módulo `m` cualquier valor de `N` limbos.
    pub fn entrar(&self, a: &[u64; N]) -> [u64; N] {
        self.mul(a, &self.r2)
    }

    /// De Montgomery al valor normal.
    pub fn salir(&self, a: &[u64; N]) -> [u64; N] {
        let mut u = [0u64; N];
        u[0] = 1;
        self.mul(a, &u)
    }

    /// `base^exponente`, con la base en Montgomery. El tiempo depende del
    /// exponente, que no puede ser un secreto.
    pub fn potencia(&self, base: &[u64; N], exponente: &[u64; N]) -> [u64; N] {
        let mut r = self.uno;
        for i in (0..64 * N).rev() {
            r = self.mul(&r, &r);
            if (exponente[i / 64] >> (i % 64)) & 1 == 1 {
                r = self.mul(&r, base);
            }
        }
        r
    }

    /// El inverso (con `m` primo), en Montgomery; el del 0 es 0.
    pub fn inverso(&self, a: &[u64; N]) -> [u64; N] {
        let mut e = self.m;
        let mut dos = [0u64; N];
        dos[0] = 2;
        restar(&mut e, &dos);
        self.potencia(a, &e)
    }
    /// Un número en orden de red de hasta `16·N` bytes, reducido (sin
    /// Montgomery); `None` si es más largo.
    pub fn reducir(&self, bytes: &[u8]) -> Option<[u64; N]> {
        let corte = bytes.len().saturating_sub(8 * N);
        let (mut alto, mut bajo) = ([0u64; N], [0u64; N]);
        if !de_bytes(&bytes[..corte], &mut alto) || !de_bytes(&bytes[corte..], &mut bajo) {
            return None;
        }
        // Entrar a Montgomery multiplica por 2^(64·N), que es lo que vale la
        // parte alta; el resultado se lee como un número normal.
        Some(self.suma(&self.entrar(&alto), &self.salir(&self.entrar(&bajo))))
    }

    /// `m >> n` más `suma`, para exponentes públicos como (p + 1) / 4.
    pub fn exponente(&self, n: u32, suma: u64) -> [u64; N] {
        let mut e = [0u64; N];
        for i in 0..N {
            let alto = self.m.get(i + 1).copied().unwrap_or(0);
            e[i] = (self.m[i] >> n) | (alto << (64 - n));
        }
        let mut s = [0u64; N];
        s[0] = suma;
        sumar(&mut e, &s);
        e
    }
}

/// `base^exponente mod m` sin que el tiempo delate el exponente: ventanas de 4
/// bits y la tabla entera leída en cada una. Todo del largo de `m`, impar;
/// `base < m`.
pub(crate) fn potencia_secreta(base: &[u64], exponente: &[u64], m: &[u64]) -> alloc::vec::Vec<u64> {
    use alloc::vec;
    let l = m.len();
    let n0 = inverso_negado(m[0]);
    let mut r2 = vec![0u64; l];
    cuadrado_de_r(&mut r2, m);
    let mut uno = vec![0u64; l];
    uno[0] = 1;
    let mut tabla = vec![vec![0u64; l]; 16];
    montgomery(&mut tabla[0], &uno, &r2, m, n0);
    let mut b = vec![0u64; l];
    montgomery(&mut b, base, &r2, m, n0);
    for i in 1..16 {
        let mut t = vec![0u64; l];
        montgomery(&mut t, &tabla[i - 1], &b, m, n0);
        tabla[i] = t;
    }
    let mut r = tabla[0].clone();
    let mut t = vec![0u64; l];
    for i in (0..16 * exponente.len()).rev() {
        for _ in 0..4 {
            montgomery(&mut t, &r, &r, m, n0);
            r.copy_from_slice(&t);
        }
        let cual = (exponente[i / 16] >> (4 * (i % 16))) & 15;
        let mut f = vec![0u64; l];
        for (j, q) in tabla.iter().enumerate() {
            elegir(&mut f, q, u64::from(core::hint::black_box(j as u64 ^ cual) == 0));
        }
        montgomery(&mut t, &r, &f, m, n0);
        r.copy_from_slice(&t);
    }
    montgomery(&mut t, &r, &uno, m, n0);
    for x in tabla.iter_mut() {
        crate::borrar_todo(x);
    }
    crate::borrar_todo(&mut r);
    t
}
