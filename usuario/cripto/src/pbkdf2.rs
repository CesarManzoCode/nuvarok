//! PBKDF2 con HMAC (RFC 8018, 5.2).

use crate::ErrorCripto;
use crate::hmac::Hmac;
use crate::resumen::{Algoritmo, LARGO_MAXIMO, Resumen};
use crate::sha1::Sha1;
use crate::sha256::Sha256;
use crate::sha512::Sha512;

fn derivar<R: Resumen>(clave: &[u8], sal: &[u8], iteraciones: u32, salida: &mut [u8]) {
    let base = Hmac::<R>::nuevo(clave);
    for (i, parte) in salida.chunks_mut(R::LARGO).enumerate() {
        let mut h = base.clone();
        h.agregar(sal);
        h.agregar(&(i as u32 + 1).to_be_bytes());
        let mut u = [0u8; LARGO_MAXIMO];
        h.terminar_en(&mut u);
        let mut t = u;
        for _ in 1..iteraciones {
            let mut h = base.clone();
            h.agregar(&u[..R::LARGO]);
            h.terminar_en(&mut u);
            for (a, b) in t.iter_mut().zip(u) {
                *a ^= b;
            }
        }
        parte.copy_from_slice(&t[..parte.len()]);
        crate::borrar(&mut t);
        crate::borrar(&mut u);
    }
}

/// Llena `salida` con la derivación de `clave` y `sal`.
pub fn pbkdf2(alg: Algoritmo, clave: &[u8], sal: &[u8], iteraciones: u32, salida: &mut [u8]) -> Result<(), ErrorCripto> {
    if iteraciones == 0 || salida.len() as u64 > u64::from(u32::MAX) * alg.largo() as u64 {
        return Err(ErrorCripto::Parametros);
    }
    match alg {
        Algoritmo::Sha1 => derivar::<Sha1>(clave, sal, iteraciones, salida),
        Algoritmo::Sha256 => derivar::<Sha256>(clave, sal, iteraciones, salida),
        Algoritmo::Sha512 => derivar::<Sha512>(clave, sal, iteraciones, salida),
    }
    Ok(())
}
