//! La aritmética módulo 2^255 - 19 que comparten X25519 y Ed25519.

use crate::entero::{self, Modulo};

pub(crate) const P: [u64; 4] = [0xffff_ffff_ffff_ffed, u64::MAX, u64::MAX, 0x7fff_ffff_ffff_ffff];

pub(crate) fn campo() -> Modulo<4> {
    Modulo::nuevo(P)
}

/// 32 bytes del menos significativo al más, como los escribe RFC 7748.
pub(crate) fn de_le(b: &[u8; 32]) -> [u64; 4] {
    let mut r = [0u64; 4];
    for (l, b) in r.iter_mut().zip(b.as_chunks::<8>().0) {
        *l = u64::from_le_bytes(*b);
    }
    r
}

pub(crate) fn a_le(n: &[u64; 4]) -> [u8; 32] {
    let mut r = [0u8; 32];
    entero::a_bytes(n, &mut r);
    r.reverse();
    r
}
