//! Paridad de RAID5 y RAID6 de btrfs: cálculo de P y Q y reconstrucción de
//! una o dos franjas de datos que faltan.
//!
//! La aritmética está en `comun::paridad`; aquí el lugar de cada franja en Q
//! es su orden lógico (ver I-034).

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::paridad::{dividir, rearmar_dos, sumar, sumar_por};

/// P y, si `con_q`, Q de franjas de datos completas.
pub fn calcular(datos: &[Option<Vec<u8>>], con_q: bool) -> (Vec<u8>, Option<Vec<u8>>) {
    let n = datos.iter().flatten().map(|d| d.len()).next().unwrap_or(0);
    let mut p = vec![0u8; n];
    for d in datos.iter().flatten() {
        sumar(&mut p, d);
    }
    if !con_q {
        return (p, None);
    }
    let mut q = vec![0u8; n];
    for (i, d) in datos.iter().enumerate() {
        if let Some(d) = d {
            sumar_por(&mut q, d, i);
        }
    }
    (p, Some(q))
}

/// Rearma las franjas de datos `faltan` (las demás están en `datos`) con P
/// y Q, las que haya. Deja las rearmadas en `datos`.
pub fn rearmar(datos: &mut [Option<Vec<u8>>], p: Option<&[u8]>, q: Option<&[u8]>, faltan: &[usize]) -> Result<(), String> {
    if p.is_none() && q.is_none() {
        return Err(String::from("no queda ninguna paridad para rearmar"));
    }
    // Lo que queda de cada paridad al quitarle las franjas presentes.
    let resto_p = |p: &[u8], datos: &[Option<Vec<u8>>]| {
        let mut r = p.to_vec();
        for (k, d) in datos.iter().enumerate() {
            if let (false, Some(d)) = (faltan.contains(&k), d) {
                sumar(&mut r, d);
            }
        }
        r
    };
    let resto_q = |q: &[u8], datos: &[Option<Vec<u8>>]| {
        let mut r = q.to_vec();
        for (k, d) in datos.iter().enumerate() {
            if let (false, Some(d)) = (faltan.contains(&k), d) {
                sumar_por(&mut r, d, k);
            }
        }
        r
    };
    match faltan.len() {
        0 => Ok(()),
        1 => {
            let x = faltan[0];
            if let Some(p) = p {
                datos[x] = Some(resto_p(p, datos));
                return Ok(());
            }
            let q = q.ok_or_else(|| String::from("falta P y no hay Q"))?;
            let mut r = resto_q(q, datos);
            dividir(&mut r, x);
            datos[x] = Some(r);
            Ok(())
        }
        2 => {
            let (p, q) = match (p, q) {
                (Some(p), Some(q)) => (p, q),
                _ => return Err(format!("faltan dos franjas de datos ({:?}) y no están P y Q", faltan)),
            };
            let (x, y) = (faltan[0].min(faltan[1]), faltan[0].max(faltan[1]));
            let mut dy = resto_p(p, datos);
            let mut dx = resto_q(q, datos);
            rearmar_dos(&mut dy, &mut dx, x, y);
            datos[x] = Some(dx);
            datos[y] = Some(dy);
            Ok(())
        }
        k => Err(format!("faltan {} franjas de datos de una fila ({:?}); la paridad cubre a lo sumo dos", k, faltan)),
    }
}
