//! Las curvas P-256 y P-384 (FIPS 186-4): verificación ECDSA y acuerdo de
//! claves ECDH. Los puntos van en coordenadas proyectivas con la suma completa
//! para a = -3 (Renes, Costello y Batina, algoritmo 4), la misma para sumar y
//! doblar; las claves privadas no deciden ningún salto ni índice.

use alloc::vec;
use alloc::vec::Vec;

use crate::entero::{self, Modulo};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curva {
    P256,
    P384,
}

/// Los parámetros en hexadecimal: p, b, n (el orden), Gx y Gy.
struct Parametros {
    p: &'static str,
    b: &'static str,
    n: &'static str,
    gx: &'static str,
    gy: &'static str,
}

const P256: Parametros = Parametros {
    p: "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
    b: "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
    n: "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
    gx: "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
    gy: "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
};

const P384: Parametros = Parametros {
    p: "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
    b: "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
    n: "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
    gx: "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
    gy: "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
};

fn hex<const N: usize>(s: &str) -> [u64; N] {
    let mut r = [0u64; N];
    for (i, c) in s.bytes().rev().enumerate() {
        let v = match c {
            b'0'..=b'9' => c - b'0',
            _ => c - b'a' + 10,
        };
        if let Some(l) = r.get_mut(i / 16) {
            *l |= u64::from(v) << (4 * (i % 16));
        }
    }
    r
}

/// Un punto (X : Y : Z) con las coordenadas en Montgomery; el neutro es
/// (0 : 1 : 0).
#[derive(Clone, Copy)]
struct Punto<const N: usize> {
    x: [u64; N],
    y: [u64; N],
    z: [u64; N],
}

struct Grupo<const N: usize> {
    f: Modulo<N>,
    orden: Modulo<N>,
    b: [u64; N],
    g: Punto<N>,
}

impl<const N: usize> Grupo<N> {
    fn nuevo(q: &Parametros) -> Grupo<N> {
        let f = Modulo::nuevo(hex(q.p));
        let g = Punto { x: f.entrar(&hex(q.gx)), y: f.entrar(&hex(q.gy)), z: f.uno };
        Grupo { b: f.entrar(&hex(q.b)), orden: Modulo::nuevo(hex(q.n)), f, g }
    }

    fn neutro(&self) -> Punto<N> {
        Punto { x: [0; N], y: self.f.uno, z: [0; N] }
    }

    fn sumar(&self, p: &Punto<N>, q: &Punto<N>) -> Punto<N> {
        let f = &self.f;
        let (mut t0, mut t1, mut t2) = (f.mul(&p.x, &q.x), f.mul(&p.y, &q.y), f.mul(&p.z, &q.z));
        let mut t3 = f.suma(&p.x, &p.y);
        let mut t4 = f.suma(&q.x, &q.y);
        t3 = f.mul(&t3, &t4);
        t4 = f.suma(&t0, &t1);
        t3 = f.resta(&t3, &t4);
        t4 = f.suma(&p.y, &p.z);
        let mut x3 = f.suma(&q.y, &q.z);
        t4 = f.mul(&t4, &x3);
        x3 = f.suma(&t1, &t2);
        t4 = f.resta(&t4, &x3);
        x3 = f.suma(&p.x, &p.z);
        let mut y3 = f.suma(&q.x, &q.z);
        x3 = f.mul(&x3, &y3);
        y3 = f.suma(&t0, &t2);
        y3 = f.resta(&x3, &y3);
        let mut z3 = f.mul(&self.b, &t2);
        x3 = f.resta(&y3, &z3);
        z3 = f.suma(&x3, &x3);
        x3 = f.suma(&x3, &z3);
        z3 = f.resta(&t1, &x3);
        x3 = f.suma(&t1, &x3);
        y3 = f.mul(&self.b, &y3);
        t1 = f.suma(&t2, &t2);
        t2 = f.suma(&t1, &t2);
        y3 = f.resta(&y3, &t2);
        y3 = f.resta(&y3, &t0);
        t1 = f.suma(&y3, &y3);
        y3 = f.suma(&t1, &y3);
        t1 = f.suma(&t0, &t0);
        t0 = f.suma(&t1, &t0);
        t0 = f.resta(&t0, &t2);
        t1 = f.mul(&t4, &y3);
        t2 = f.mul(&t0, &y3);
        y3 = f.mul(&x3, &z3);
        y3 = f.suma(&y3, &t2);
        x3 = f.mul(&t3, &x3);
        x3 = f.resta(&x3, &t1);
        z3 = f.mul(&t4, &z3);
        t1 = f.mul(&t3, &t0);
        z3 = f.suma(&z3, &t1);
        Punto { x: x3, y: y3, z: z3 }
    }

    /// `k·p` por ventanas de 4 bits, leyendo la tabla entera en cada una.
    fn multiplicar(&self, k: &[u64; N], p: &Punto<N>) -> Punto<N> {
        let mut tabla = [self.neutro(); 16];
        for i in 1..16 {
            tabla[i] = self.sumar(&tabla[i - 1], p);
        }
        let mut r = self.neutro();
        for i in (0..16 * N).rev() {
            for _ in 0..4 {
                r = self.sumar(&r, &r);
            }
            let cual = (k[i / 16] >> (4 * (i % 16))) & 15;
            let mut t = self.neutro();
            for (j, q) in tabla.iter().enumerate() {
                let si = u64::from(core::hint::black_box(j as u64 ^ cual) == 0);
                entero::elegir(&mut t.x, &q.x, si);
                entero::elegir(&mut t.y, &q.y, si);
                entero::elegir(&mut t.z, &q.z, si);
            }
            r = self.sumar(&r, &t);
        }
        r
    }

    /// Lee un punto sin comprimir (`04 || x || y`) y comprueba que está en la
    /// curva. El cofactor es 1: con eso ya es del grupo.
    fn leer(&self, datos: &[u8]) -> Option<Punto<N>> {
        let (&marca, resto) = datos.split_first()?;
        if marca != 4 || resto.len() != 16 * N {
            return None;
        }
        let (mut x, mut y) = ([0u64; N], [0u64; N]);
        if !entero::de_bytes(&resto[..8 * N], &mut x)
            || !entero::de_bytes(&resto[8 * N..], &mut y)
            || !entero::menor(&x, &self.f.m)
            || !entero::menor(&y, &self.f.m)
        {
            return None;
        }
        let f = &self.f;
        let (x, y) = (f.entrar(&x), f.entrar(&y));
        // y² = x³ - 3x + b
        let mut d = f.mul(&f.mul(&x, &x), &x);
        d = f.resta(&d, &f.suma(&f.suma(&x, &x), &x));
        d = f.suma(&d, &self.b);
        (f.mul(&y, &y) == d).then_some(Punto { x, y, z: f.uno })
    }

    /// Las coordenadas afines, fuera de Montgomery; `None` para el neutro.
    fn afin(&self, p: &Punto<N>) -> Option<([u64; N], [u64; N])> {
        if entero::es_cero(&p.z) {
            return None;
        }
        let zi = self.f.inverso(&p.z);
        Some((self.f.salir(&self.f.mul(&p.x, &zi)), self.f.salir(&self.f.mul(&p.y, &zi))))
    }

    /// Un escalar en [1, n-1].
    fn escalar(&self, datos: &[u8]) -> Option<[u64; N]> {
        let mut k = [0u64; N];
        (entero::de_bytes(datos, &mut k) && !entero::es_cero(&k) && entero::menor(&k, &self.orden.m)).then_some(k)
    }

    fn verificar(&self, publica: &[u8], resumen: &[u8], r: &[u8], s: &[u8]) -> bool {
        let (Some(q), Some(r), Some(s)) = (self.leer(publica), self.escalar(r), self.escalar(s)) else { return false };
        // Los bits de la izquierda del resumen, tantos como tiene el orden.
        let mut z = [0u64; N];
        if !entero::de_bytes(&resumen[..resumen.len().min(8 * N)], &mut z) {
            return false;
        }
        let n = &self.orden;
        // w = s^-1 en Montgomery: el producto con un valor normal sale normal.
        let w = n.inverso(&n.entrar(&s));
        let z = n.salir(&n.entrar(&z));
        let u1 = n.mul(&z, &w);
        let u2 = n.mul(&r, &w);
        let suma = self.sumar(&self.multiplicar(&u1, &self.g), &self.multiplicar(&u2, &q));
        let Some((x, _)) = self.afin(&suma) else { return false };
        n.salir(&n.entrar(&x)) == r
    }

    fn publica(&self, privada: &[u8]) -> Option<Vec<u8>> {
        let k = self.escalar(privada)?;
        let (x, y) = self.afin(&self.multiplicar(&k, &self.g))?;
        let mut salida = vec![4u8; 1 + 16 * N];
        entero::a_bytes(&x, &mut salida[1..1 + 8 * N]);
        entero::a_bytes(&y, &mut salida[1 + 8 * N..]);
        Some(salida)
    }

    fn acordar(&self, privada: &[u8], publica: &[u8]) -> Option<Vec<u8>> {
        let k = self.escalar(privada)?;
        let q = self.leer(publica)?;
        let (x, _) = self.afin(&self.multiplicar(&k, &q))?;
        let mut salida = vec![0u8; 8 * N];
        entero::a_bytes(&x, &mut salida);
        Some(salida)
    }
}

/// Verifica una firma ECDSA (`r`, `s`, en orden de red) de `resumen` con la
/// clave `publica` sin comprimir.
pub fn verificar(curva: Curva, publica: &[u8], resumen: &[u8], r: &[u8], s: &[u8]) -> bool {
    match curva {
        Curva::P256 => Grupo::<4>::nuevo(&P256).verificar(publica, resumen, r, s),
        Curva::P384 => Grupo::<6>::nuevo(&P384).verificar(publica, resumen, r, s),
    }
}

/// La clave pública de `privada`; `None` si no es un escalar de la curva.
pub fn publica(curva: Curva, privada: &[u8]) -> Option<Vec<u8>> {
    match curva {
        Curva::P256 => Grupo::<4>::nuevo(&P256).publica(privada),
        Curva::P384 => Grupo::<6>::nuevo(&P384).publica(privada),
    }
}

/// El secreto compartido (la coordenada x); `None` si algo no es válido.
pub fn acordar(curva: Curva, privada: &[u8], publica: &[u8]) -> Option<Vec<u8>> {
    match curva {
        Curva::P256 => Grupo::<4>::nuevo(&P256).acordar(privada, publica),
        Curva::P384 => Grupo::<6>::nuevo(&P384).acordar(privada, publica),
    }
}
