//! Verificación Ed25519 (RFC 8032), sin cofactor: `[s]B - [k]A` tiene que
//! codificarse exactamente como `R`. Se rechazan las codificaciones no
//! canónicas, `s ≥ L` y las claves de orden pequeño.

use crate::curva25519::{P, a_le, campo, de_le};
use crate::entero::{self, Modulo};
use crate::hash::Hash;

/// El orden del grupo, 2^252 + 27742317777372353535851937790883648493.
const L: [u64; 4] = [0x5812_631a_5cf5_d3ed, 0x14de_f9de_a2f7_9cd6, 0, 0x1000_0000_0000_0000];

/// Coordenadas extendidas (X : Y : Z : T) en Montgomery.
#[derive(Clone, Copy)]
struct Punto {
    x: [u64; 4],
    y: [u64; 4],
    z: [u64; 4],
    t: [u64; 4],
}

struct Curva {
    f: Modulo<4>,
    d: [u64; 4],
    /// 2^((p-1)/4), una raíz de -1.
    raiz: [u64; 4],
}

impl Curva {
    fn nueva() -> Curva {
        let f = campo();
        let numero = |n: u64| f.entrar(&[n, 0, 0, 0]);
        // d = -121665/121666
        let d = f.mul(&f.resta(&[0; 4], &numero(121665)), &f.inverso(&numero(121666)));
        let cuarto = [0xffff_ffff_ffff_fffb, u64::MAX, u64::MAX, 0x1fff_ffff_ffff_ffff];
        let raiz = f.potencia(&numero(2), &cuarto);
        Curva { f, d, raiz }
    }

    fn neutro(&self) -> Punto {
        Punto { x: [0; 4], y: self.f.uno, z: self.f.uno, t: [0; 4] }
    }

    /// La suma unificada, completa en esta curva: sirve también para doblar.
    fn sumar(&self, p: &Punto, q: &Punto) -> Punto {
        let f = &self.f;
        let a = f.mul(&f.resta(&p.y, &p.x), &f.resta(&q.y, &q.x));
        let b = f.mul(&f.suma(&p.y, &p.x), &f.suma(&q.y, &q.x));
        let c = f.mul(&f.mul(&p.t, &q.t), &f.suma(&self.d, &self.d));
        let zz = f.mul(&p.z, &q.z);
        let d = f.suma(&zz, &zz);
        let e = f.resta(&b, &a);
        let ff = f.resta(&d, &c);
        let g = f.suma(&d, &c);
        let h = f.suma(&b, &a);
        Punto { x: f.mul(&e, &ff), y: f.mul(&g, &h), z: f.mul(&ff, &g), t: f.mul(&e, &h) }
    }

    /// Para escalares públicos (es verificación).
    fn multiplicar(&self, k: &[u64; 4], p: &Punto) -> Punto {
        let mut r = self.neutro();
        for i in (0..256).rev() {
            r = self.sumar(&r, &r);
            if (k[i / 64] >> (i % 64)) & 1 == 1 {
                r = self.sumar(&r, p);
            }
        }
        r
    }

    fn decodificar(&self, datos: &[u8; 32]) -> Option<Punto> {
        let f = &self.f;
        let signo = u64::from(datos[31] >> 7);
        let mut b = *datos;
        b[31] &= 0x7f;
        let y = de_le(&b);
        if !entero::menor(&y, &P) {
            return None;
        }
        let y = f.entrar(&y);
        let yy = f.mul(&y, &y);
        let u = f.resta(&yy, &f.uno);
        let v = f.suma(&f.mul(&self.d, &yy), &f.uno);
        let v3 = f.mul(&f.mul(&v, &v), &v);
        let v7 = f.mul(&f.mul(&v3, &v3), &v);
        // x = u·v³·(u·v⁷)^((p-5)/8)
        let octavo = [0xffff_ffff_ffff_fffd, u64::MAX, u64::MAX, 0x0fff_ffff_ffff_ffff];
        let mut x = f.mul(&f.mul(&u, &v3), &f.potencia(&f.mul(&u, &v7), &octavo));
        let vxx = f.mul(&v, &f.mul(&x, &x));
        if vxx != u {
            if vxx != f.resta(&[0; 4], &u) {
                return None;
            }
            x = f.mul(&x, &self.raiz);
        }
        let normal = f.salir(&x);
        if entero::es_cero(&normal) && signo == 1 {
            return None;
        }
        if normal[0] & 1 != signo {
            x = f.resta(&[0; 4], &x);
        }
        Some(Punto { x, y, z: f.uno, t: f.mul(&x, &y) })
    }

    fn codificar(&self, p: &Punto) -> [u8; 32] {
        let f = &self.f;
        let zi = f.inverso(&p.z);
        let x = f.salir(&f.mul(&p.x, &zi));
        let mut r = a_le(&f.salir(&f.mul(&p.y, &zi)));
        r[31] |= ((x[0] & 1) as u8) << 7;
        r
    }
}

/// Verifica la firma `R || s` de `mensaje` con la clave `publica`.
pub fn verificar(publica: &[u8], mensaje: &[u8], firma: &[u8]) -> bool {
    let (Ok(publica), Ok(firma)) = (<&[u8; 32]>::try_from(publica), <&[u8; 64]>::try_from(firma)) else {
        return false;
    };
    let mut r = [0u8; 32];
    r.copy_from_slice(&firma[..32]);
    let mut s = [0u8; 32];
    s.copy_from_slice(&firma[32..]);
    let s = de_le(&s);
    if !entero::menor(&s, &L) {
        return false;
    }
    let c = Curva::nueva();
    let Some(a) = c.decodificar(publica) else { return false };
    let mut ocho = a;
    for _ in 0..3 {
        ocho = c.sumar(&ocho, &ocho);
    }
    if c.codificar(&ocho) == c.codificar(&c.neutro()) {
        return false;
    }
    // k = SHA-512(R || A || M) módulo L, en dos mitades: k = bajo + alto·2^256.
    let resumen = Hash::Sha512.resumir(&[&r, publica, mensaje]);
    let mitad = |i: usize| {
        let mut b = [0u8; 32];
        b.copy_from_slice(&resumen[i..i + 32]);
        de_le(&b)
    };
    let l = Modulo::<4>::nuevo(L);
    let bajo = l.salir(&l.entrar(&mitad(0)));
    // entrar(x) = x·2^256, ya reducido.
    let alto = l.entrar(&mitad(32));
    let k = l.suma(&bajo, &alto);
    // La base: y = 4/5 con x par.
    let mut base = [0x66u8; 32];
    base[0] = 0x58;
    let Some(b) = c.decodificar(&base) else { return false };
    let negado = Punto { x: c.f.resta(&[0; 4], &a.x), t: c.f.resta(&[0; 4], &a.t), ..a };
    let suma = c.sumar(&c.multiplicar(&s, &b), &c.multiplicar(&k, &negado));
    c.codificar(&suma) == r
}
