//! La división antiforense de LUKS1 (la misma en LUKS2): la clave se reparte en
//! miles de franjas de modo que hacen falta todas; borrar cualquier parte la
//! destruye, aunque el medio conserve restos.

use cripto::Algoritmo;

use crate::{ErrorCifrado, Secreto, azar};

/// Franjas de LUKS2 (cryptsetup no acepta otras).
pub(crate) const FRANJAS: usize = 4000;

/// Cada tramo del largo del resumen se reemplaza por `H(número || tramo)`.
fn difundir(alg: Algoritmo, bloque: &mut [u8]) {
    for (i, tramo) in bloque.chunks_mut(alg.largo()).enumerate() {
        let h = Secreto(alg.resumir(&[&(i as u32).to_be_bytes(), tramo]));
        let n = tramo.len();
        tramo.copy_from_slice(&h.0[..n]);
    }
}

fn acumular(alg: Algoritmo, material: &[u8], largo: usize, franjas: usize) -> Secreto {
    let mut d = Secreto::cero(largo);
    for franja in material.chunks_exact(largo).take(franjas - 1) {
        for (a, b) in d.0.iter_mut().zip(franja) {
            *a ^= b;
        }
        difundir(alg, &mut d.0);
    }
    d
}

/// Reparte `clave` en `franjas * clave.len()` bytes, al principio de `material`.
pub(crate) fn dividir(alg: Algoritmo, clave: &[u8], franjas: usize, material: &mut [u8]) -> Result<(), ErrorCifrado> {
    let largo = clave.len();
    azar(&mut material[..largo * (franjas - 1)])?;
    let d = acumular(alg, material, largo, franjas);
    for ((ultimo, a), b) in material[largo * (franjas - 1)..largo * franjas].iter_mut().zip(&d.0).zip(clave) {
        *ultimo = a ^ b;
    }
    Ok(())
}

/// La clave a partir de sus franjas.
pub(crate) fn unir(alg: Algoritmo, material: &[u8], largo: usize, franjas: usize) -> Secreto {
    let mut d = acumular(alg, material, largo, franjas);
    for (a, b) in d.0.iter_mut().zip(&material[largo * (franjas - 1)..largo * franjas]) {
        *a ^= b;
    }
    d
}
