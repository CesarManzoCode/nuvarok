//! X25519 (RFC 7748).

use crate::curva25519::{a_le, campo, de_le};
use crate::entero;

fn cambiar(a: &mut [u64; 4], b: &mut [u64; 4], si: u64) {
    let t = *a;
    entero::elegir(a, b, si);
    entero::elegir(b, &t, si);
}

/// La función X25519 de `escalar` sobre la coordenada `u`.
pub fn x25519(escalar: &[u8; 32], u: &[u8; 32]) -> [u8; 32] {
    let f = campo();
    let mut k = *escalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;
    let mut u = *u;
    u[31] &= 127;
    let x1 = f.entrar(&de_le(&u));
    let a24 = f.entrar(&[121665, 0, 0, 0]);
    let (mut x2, mut z2, mut x3, mut z3) = (f.uno, [0u64; 4], x1, f.uno);
    let mut cambiado = 0u64;
    for t in (0..255).rev() {
        let bit = u64::from(k[t / 8] >> (t % 8)) & 1;
        cambiado ^= bit;
        cambiar(&mut x2, &mut x3, cambiado);
        cambiar(&mut z2, &mut z3, cambiado);
        cambiado = bit;
        let a = f.suma(&x2, &z2);
        let aa = f.mul(&a, &a);
        let b = f.resta(&x2, &z2);
        let bb = f.mul(&b, &b);
        let e = f.resta(&aa, &bb);
        let da = f.mul(&f.resta(&x3, &z3), &a);
        let cb = f.mul(&f.suma(&x3, &z3), &b);
        let s = f.suma(&da, &cb);
        let d = f.resta(&da, &cb);
        x3 = f.mul(&s, &s);
        z3 = f.mul(&x1, &f.mul(&d, &d));
        x2 = f.mul(&aa, &bb);
        z2 = f.mul(&e, &f.suma(&aa, &f.mul(&a24, &e)));
    }
    cambiar(&mut x2, &mut x3, cambiado);
    cambiar(&mut z2, &mut z3, cambiado);
    a_le(&f.salir(&f.mul(&x2, &f.inverso(&z2))))
}

/// La clave pública de `privada`.
pub fn publica(privada: &[u8; 32]) -> [u8; 32] {
    let mut nueve = [0u8; 32];
    nueve[0] = 9;
    x25519(privada, &nueve)
}

/// El secreto compartido; `None` si sale todo en cero (la clave del otro era
/// de orden pequeño).
pub fn acordar(privada: &[u8; 32], publica: &[u8; 32]) -> Option<[u8; 32]> {
    let s = x25519(privada, publica);
    (!crate::igual_constante(&s, &[0; 32])).then_some(s)
}
