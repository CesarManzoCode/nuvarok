//! Paridad de RAID5 y RAID6: cálculo de P y Q y reconstrucción de una o dos
//! franjas de datos que faltan.
//!
//! P es el o exclusivo de las franjas de datos. Q es `Σ gⁱ·Dᵢ` en el cuerpo
//! de 256 elementos con el polinomio `x⁸ + x⁴ + x³ + x² + 1` (0x11d) y
//! generador `g = 2`, con `i` el lugar de la franja de datos en orden lógico
//! (lo publicado sobre RAID-6; ver I-034).

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Tablas de exponentes y logaritmos del cuerpo.
struct Cuerpo {
    exp: [u8; 512],
    log: [u8; 256],
}

impl Cuerpo {
    fn nuevo() -> Cuerpo {
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x: u32 = 1;
        for i in 0..255 {
            exp[i] = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11d;
            }
        }
        for i in 255..512 {
            exp[i] = exp[i - 255];
        }
        Cuerpo { exp, log }
    }

    fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 {
            return 0;
        }
        self.exp[self.log[a as usize] as usize + self.log[b as usize] as usize]
    }

    /// `g^e` con `e` entre 0 y 254.
    fn pot(&self, e: usize) -> u8 {
        self.exp[e % 255]
    }

    fn inv(&self, a: u8) -> u8 {
        self.exp[(255 - self.log[a as usize] as usize) % 255]
    }
}

/// P y, si `con_q`, Q de franjas de datos completas.
pub fn calcular(datos: &[Option<Vec<u8>>], con_q: bool) -> (Vec<u8>, Option<Vec<u8>>) {
    let n = datos.iter().flatten().map(|d| d.len()).next().unwrap_or(0);
    let mut p = vec![0u8; n];
    for d in datos.iter().flatten() {
        for (x, y) in p.iter_mut().zip(d.iter()) {
            *x ^= *y;
        }
    }
    if !con_q {
        return (p, None);
    }
    let c = Cuerpo::nuevo();
    let mut q = vec![0u8; n];
    for (i, d) in datos.iter().enumerate() {
        if let Some(d) = d {
            let g = c.pot(i);
            for (x, y) in q.iter_mut().zip(d.iter()) {
                *x ^= c.mul(g, *y);
            }
        }
    }
    (p, Some(q))
}

/// Rearma las franjas de datos `faltan` (las demás están en `datos`) con P
/// y Q, las que haya. Deja las rearmadas en `datos`.
pub fn rearmar(datos: &mut [Option<Vec<u8>>], p: Option<&[u8]>, q: Option<&[u8]>, faltan: &[usize]) -> Result<(), String> {
    let n = p.or(q).map(|x| x.len()).ok_or_else(|| String::from("no queda ninguna paridad para rearmar"))?;
    let c = Cuerpo::nuevo();
    match faltan.len() {
        0 => Ok(()),
        1 => {
            let x = faltan[0];
            if let Some(p) = p {
                let mut r = p.to_vec();
                for (k, d) in datos.iter().enumerate() {
                    if k != x {
                        if let Some(d) = d {
                            for (a, b) in r.iter_mut().zip(d.iter()) {
                                *a ^= *b;
                            }
                        }
                    }
                }
                datos[x] = Some(r);
                return Ok(());
            }
            let q = q.ok_or_else(|| String::from("falta P y no hay Q"))?;
            // Dx = g^-x · (Q ⊕ Σ_{i≠x} gⁱ·Dᵢ)
            let mut r = q.to_vec();
            for (k, d) in datos.iter().enumerate() {
                if k != x {
                    if let Some(d) = d {
                        let g = c.pot(k);
                        for (a, b) in r.iter_mut().zip(d.iter()) {
                            *a ^= c.mul(g, *b);
                        }
                    }
                }
            }
            let inv = c.inv(c.pot(x));
            for a in r.iter_mut() {
                *a = c.mul(inv, *a);
            }
            datos[x] = Some(r);
            Ok(())
        }
        2 => {
            let (p, q) = match (p, q) {
                (Some(p), Some(q)) => (p, q),
                _ => return Err(format!("faltan dos franjas de datos ({:?}) y no están P y Q", faltan)),
            };
            let (x, y) = (faltan[0].min(faltan[1]), faltan[0].max(faltan[1]));
            let mut pxy = p.to_vec();
            let mut qxy = q.to_vec();
            for (k, d) in datos.iter().enumerate() {
                if k == x || k == y {
                    continue;
                }
                if let Some(d) = d {
                    let g = c.pot(k);
                    for i in 0..n {
                        pxy[i] ^= d[i];
                        qxy[i] ^= c.mul(g, d[i]);
                    }
                }
            }
            // A = g^(y-x) / (g^(y-x) ⊕ 1), B = g^-x / (g^(y-x) ⊕ 1)
            let gyx = c.pot(y - x);
            let den = c.inv(gyx ^ 1);
            let a = c.mul(gyx, den);
            let b = c.mul(c.inv(c.pot(x)), den);
            let mut dx = vec![0u8; n];
            let mut dy = vec![0u8; n];
            for i in 0..n {
                dx[i] = c.mul(a, pxy[i]) ^ c.mul(b, qxy[i]);
                dy[i] = pxy[i] ^ dx[i];
            }
            datos[x] = Some(dx);
            datos[y] = Some(dy);
            Ok(())
        }
        k => Err(format!("faltan {} franjas de datos de una fila ({:?}); la paridad cubre a lo sumo dos", k, faltan)),
    }
}
