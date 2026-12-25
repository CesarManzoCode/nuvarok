//! `SO_ATTACH_FILTER`: el programa BPF clásico que un socket corre sobre cada
//! mensaje que le llega y dice cuánto se queda (0 = nada).

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::errno::{Errno, Res};
use crate::usuario;

const MAXIMO: usize = 4096;
/// Desde aquí (`SKF_AD_OFF`) no se leen bytes sino datos del mensaje.
const DATOS_APARTE: u32 = -0x1000i32 as u32;

/// Lo que se sabe del mensaje sin estar en sus bytes.
mod aparte {
    pub const PROTOCOLO: u32 = 0;
    pub const CLASE: u32 = 4;
    pub const INTERFAZ: u32 = 8;
    pub const MARCA: u32 = 20;
    pub const COLA: u32 = 24;
    pub const APARATO: u32 = 28;
    pub const DISPERSION: u32 = 32;
    pub const PROCESADOR: u32 = 36;
    pub const XOR_X: u32 = 40;
    pub const ETIQUETA: u32 = 44;
    pub const HAY_ETIQUETA: u32 = 48;
    pub const AZAR: u32 = 56;
    pub const PROTOCOLO_ETIQUETA: u32 = 60;
}

/// `struct sock_filter`.
#[derive(Clone, Copy)]
struct Instruccion {
    codigo: u16,
    si: u8,
    no: u8,
    k: u32,
}

pub(crate) struct Filtro(Vec<Instruccion>);

impl Filtro {
    /// De un `struct sock_fprog`.
    pub fn leer(valor: &[u8]) -> Res<Arc<Filtro>> {
        let (Some(n), Some(dir), 16) = (valor.first_chunk::<2>(), valor.last_chunk::<8>(), valor.len()) else {
            return Err(Errno::EINVAL);
        };
        let n = usize::from(u16::from_le_bytes(*n));
        if n == 0 || n > MAXIMO {
            return Err(Errno::EINVAL);
        }
        let p: Vec<Instruccion> = usuario::leer_lista::<u64>(u64::from_le_bytes(*dir), n)?
            .iter()
            .map(|v| Instruccion { codigo: *v as u16, si: (*v >> 16) as u8, no: (*v >> 24) as u8, k: (*v >> 32) as u32 })
            .collect();
        comprobar(&p)?;
        Ok(Arc::new(Filtro(p)))
    }

    /// Cuántos bytes de `d` se quedan.
    pub fn correr(&self, d: &[u8]) -> usize {
        self.resultado(d).unwrap_or(0) as usize
    }

    /// `None`: leyó fuera del mensaje o dividió entre 0, que es descartarlo.
    fn resultado(&self, d: &[u8]) -> Option<u32> {
        let (mut a, mut x) = (0u32, 0u32);
        let mut m = [0u32; 16];
        let mut i = 0;
        while let Some(o) = self.0.get(i) {
            i += 1;
            let k = o.k;
            // Los de cálculo y salto con el bit 3 usan `x` en vez de `k`.
            let v = if o.codigo & 0x08 != 0 { x } else { k };
            match o.codigo {
                0x20 | 0x28 | 0x30 if k >= DATOS_APARTE => match k - DATOS_APARTE {
                    aparte::XOR_X => a ^= x,
                    aparte::AZAR => {
                        let mut b = [0; 4];
                        biblioteca::llamada::azar_obtener(&mut b).ok()?;
                        a = u32::from_le_bytes(b);
                    }
                    // Sin aparato de por medio, lo demás vale 0.
                    _ => a = 0,
                },
                0x20 => a = leer(d, k, 4)?,
                0x28 => a = leer(d, k, 2)?,
                0x30 => a = leer(d, k, 1)?,
                0x40 => a = leer(d, x.checked_add(k)?, 4)?,
                0x48 => a = leer(d, x.checked_add(k)?, 2)?,
                0x50 => a = leer(d, x.checked_add(k)?, 1)?,
                // El largo de una cabecera IP: 4 veces los 4 bits bajos.
                0xb1 => x = (leer(d, k, 1)? & 15) * 4,
                0x80 => a = d.len() as u32,
                0x81 => x = d.len() as u32,
                0x00 => a = k,
                0x01 => x = k,
                0x60 => a = m[k as usize & 15],
                0x61 => x = m[k as usize & 15],
                0x02 => m[k as usize & 15] = a,
                0x03 => m[k as usize & 15] = x,
                0x04 | 0x0c => a = a.wrapping_add(v),
                0x14 | 0x1c => a = a.wrapping_sub(v),
                0x24 | 0x2c => a = a.wrapping_mul(v),
                0x34 | 0x3c => a = a.checked_div(v)?,
                0x94 | 0x9c => a = a.checked_rem(v)?,
                0x44 | 0x4c => a |= v,
                0x54 | 0x5c => a &= v,
                0xa4 | 0xac => a ^= v,
                0x64 | 0x6c => a = a.wrapping_shl(v),
                0x74 | 0x7c => a = a.wrapping_shr(v),
                0x84 => a = a.wrapping_neg(),
                0x05 => i += k as usize,
                0x15 | 0x1d | 0x25 | 0x2d | 0x35 | 0x3d | 0x45 | 0x4d => {
                    let cumple = match o.codigo & 0xf0 {
                        0x10 => a == v,
                        0x20 => a > v,
                        0x30 => a >= v,
                        _ => a & v != 0,
                    };
                    i += usize::from(if cumple { o.si } else { o.no });
                }
                0x06 => return Some(k),
                0x16 => return Some(a),
                0x07 => x = a,
                0x87 => a = x,
                _ => return None,
            }
        }
        // `comprobar` no deja llegar aquí.
        None
    }
}

/// `n` bytes desde `desde`, en el orden de la red.
fn leer(d: &[u8], desde: u32, n: usize) -> Option<u32> {
    let desde = desde as usize;
    Some(d.get(desde..desde.checked_add(n)?)?.iter().fold(0, |v, b| v << 8 | u32::from(*b)))
}

/// Solo instrucciones conocidas y saltos hacia adelante y dentro del programa:
/// siempre acaba.
fn comprobar(p: &[Instruccion]) -> Res<()> {
    let n = p.len();
    for (i, x) in p.iter().enumerate() {
        let quedan = n - i - 1;
        let bien = match x.codigo {
            0x20 | 0x28 | 0x30 if x.k >= DATOS_APARTE => matches!(
                x.k - DATOS_APARTE,
                aparte::PROTOCOLO
                    | aparte::CLASE
                    | aparte::INTERFAZ
                    | aparte::MARCA
                    | aparte::COLA
                    | aparte::APARATO
                    | aparte::DISPERSION
                    | aparte::PROCESADOR
                    | aparte::XOR_X
                    | aparte::ETIQUETA
                    | aparte::HAY_ETIQUETA
                    | aparte::AZAR
                    | aparte::PROTOCOLO_ETIQUETA
            ),
            // Las cabeceras de red y de enlace (posiciones negativas) no llegan aquí.
            0x20 | 0x28 | 0x30 | 0xb1 => x.k <= i32::MAX as u32,
            0x40 | 0x48 | 0x50 | 0x80 | 0x81 | 0x00 | 0x01 => true,
            0x60 | 0x61 | 0x02 | 0x03 => x.k < 16,
            0x04 | 0x0c | 0x14 | 0x1c | 0x24 | 0x2c | 0x44 | 0x4c | 0x54 | 0x5c | 0xa4 | 0xac | 0x3c | 0x9c | 0x6c | 0x7c | 0x84 => true,
            0x34 | 0x94 => x.k != 0,
            0x64 | 0x74 => x.k < 32,
            0x05 => (x.k as usize) < quedan,
            0x15 | 0x1d | 0x25 | 0x2d | 0x35 | 0x3d | 0x45 | 0x4d => usize::from(x.si.max(x.no)) < quedan,
            0x06 | 0x16 | 0x07 | 0x87 => true,
            _ => false,
        };
        if !bien {
            return Err(Errno::EINVAL);
        }
    }
    match p.last() {
        Some(x) if matches!(x.codigo, 0x06 | 0x16) => Ok(()),
        _ => Err(Errno::EINVAL),
    }
}
