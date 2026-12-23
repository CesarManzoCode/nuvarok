//! HKDF (RFC 5869).

use alloc::vec::Vec;

use crate::ErrorCripto;
use crate::hash::Hash;

/// La clave pseudoaleatoria de `material` con la `sal`.
pub fn extraer(h: Hash, sal: &[u8], material: &[u8]) -> Vec<u8> {
    h.hmac(sal, &[material])
}

/// `largo` bytes derivados de `clave` (la de `extraer`) para `info`.
pub fn expandir(h: Hash, clave: &[u8], info: &[u8], largo: usize) -> Result<Vec<u8>, ErrorCripto> {
    if largo > 255 * h.largo() {
        return Err(ErrorCripto::Parametros);
    }
    let mut salida = Vec::with_capacity(largo);
    let mut previo = Vec::new();
    let mut i = 1u8;
    while salida.len() < largo {
        previo = h.hmac(clave, &[&previo, info, &[i]]);
        let n = previo.len().min(largo - salida.len());
        salida.extend_from_slice(&previo[..n]);
        i = i.wrapping_add(1);
    }
    Ok(salida)
}
