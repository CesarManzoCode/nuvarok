//! La envoltura de claves con AES (RFC 3394).

use alloc::vec;
use alloc::vec::Vec;

use crate::ErrorCripto;
use crate::aes::Aes;

const MARCA: [u8; 8] = [0xa6; 8];

/// Envuelve `clara` (múltiplo de 8 bytes, 16 o más): sale con 8 bytes más.
pub fn envolver(clave: &[u8], clara: &[u8]) -> Result<Vec<u8>, ErrorCripto> {
    if clara.len() < 16 || clara.len() % 8 != 0 {
        return Err(ErrorCripto::Parametros);
    }
    let aes = Aes::nuevo(clave)?;
    let mut r = vec![0u8; clara.len() + 8];
    r[8..].copy_from_slice(clara);
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&MARCA);
    let mut t = 0u64;
    for _ in 0..6 {
        for trozo in r[8..].chunks_exact_mut(8) {
            b[8..].copy_from_slice(trozo);
            aes.cifrar_bloque(&mut b);
            t += 1;
            for (a, x) in b[..8].iter_mut().zip(t.to_be_bytes()) {
                *a ^= x;
            }
            trozo.copy_from_slice(&b[8..]);
        }
    }
    r[..8].copy_from_slice(&b[..8]);
    Ok(r)
}

/// Lo contrario de `envolver`; `None` si el largo no vale o la clave no era esa.
pub fn desenvolver(clave: &[u8], envuelta: &[u8]) -> Option<Vec<u8>> {
    if envuelta.len() < 24 || envuelta.len() % 8 != 0 {
        return None;
    }
    let aes = Aes::nuevo(clave).ok()?;
    let mut r = envuelta[8..].to_vec();
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&envuelta[..8]);
    let mut t = 6 * (r.len() as u64 / 8);
    for _ in 0..6 {
        for trozo in r.chunks_exact_mut(8).rev() {
            for (a, x) in b[..8].iter_mut().zip(t.to_be_bytes()) {
                *a ^= x;
            }
            t -= 1;
            b[8..].copy_from_slice(trozo);
            aes.descifrar_bloque(&mut b);
            trozo.copy_from_slice(&b[8..]);
        }
    }
    if crate::igual_constante(&b[..8], &MARCA) {
        return Some(r);
    }
    crate::borrar(&mut r);
    None
}
