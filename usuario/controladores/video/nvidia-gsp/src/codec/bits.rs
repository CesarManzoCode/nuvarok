//! Leer bits de las cabeceras de un flujo de video, y partirlo en unidades.

use alloc::vec::Vec;

use controlador::Fallo;

/// Los bytes de una unidad sin los que se intercalan para no imitar un comienzo.
pub fn limpiar(unidad: &[u8], maximo: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(unidad.len().min(maximo));
    let mut ceros = 0;
    for &b in unidad {
        if v.len() >= maximo {
            break;
        }
        if ceros >= 2 && b == 3 {
            ceros = 0;
            continue;
        }
        ceros = if b == 0 { ceros + 1 } else { 0 };
        v.push(b);
    }
    v
}

/// Las unidades de un flujo con comienzos `00 00 01`: dónde empieza y dónde
/// termina cada una, sin el comienzo.
pub fn unidades(datos: &[u8]) -> Vec<(usize, usize)> {
    let mut v: Vec<(usize, usize)> = Vec::new();
    let mut n = 0;
    while n + 3 <= datos.len() {
        if datos[n + 2] > 1 {
            n += 3;
        } else if datos[n] == 0 && datos[n + 1] == 0 && datos[n + 2] == 1 {
            if let Some(u) = v.last_mut() {
                u.1 = n;
            }
            v.push((n + 3, datos.len()));
            n += 3;
        } else {
            n += 1;
        }
    }
    for u in &mut v {
        // Los ceros del final son relleno o parte del comienzo que sigue.
        while u.1 > u.0 && datos[u.1 - 1] == 0 {
            u.1 -= 1;
        }
    }
    v.retain(|u| u.1 > u.0);
    v
}

pub struct Bits<'a> {
    datos: &'a [u8],
    en: usize,
}

impl<'a> Bits<'a> {
    pub fn nuevos(datos: &'a [u8]) -> Bits<'a> {
        Bits { datos, en: 0 }
    }

    pub fn uno(&mut self) -> Result<bool, Fallo> {
        let b = self.datos.get(self.en / 8).ok_or_else(|| Fallo::protocolo("una cabecera del flujo de video está cortada"))?;
        let v = b >> (7 - self.en % 8) & 1 != 0;
        self.en += 1;
        Ok(v)
    }

    /// Hasta 32 bits.
    pub fn n(&mut self, cuantos: u32) -> Result<u32, Fallo> {
        let mut v = 0u32;
        for _ in 0..cuantos {
            v = v << 1 | u32::from(self.uno()?);
        }
        Ok(v)
    }

    /// Exp-Golomb sin signo.
    pub fn ue(&mut self) -> Result<u32, Fallo> {
        let mut ceros = 0;
        while !self.uno()? {
            ceros += 1;
            if ceros > 32 {
                return Err(Fallo::protocolo("un número de una cabecera del flujo de video es imposible"));
            }
        }
        let resto = u64::from(self.n(ceros)?);
        Ok(((1u64 << ceros) - 1 + resto).min(u64::from(u32::MAX)) as u32)
    }

    /// Exp-Golomb con signo.
    pub fn se(&mut self) -> Result<i32, Fallo> {
        let v = i64::from(self.ue()?);
        let x = if v % 2 == 1 { (v + 1) / 2 } else { -(v / 2) };
        Ok(x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
    }

    /// Lo mismo, con el máximo que admite la norma.
    pub fn hasta(&mut self, maximo: u32, que: &str) -> Result<u32, Fallo> {
        let v = self.ue()?;
        if v > maximo {
            return Err(Fallo::protocolo(alloc::format!("flujo de video: {} vale {} y el máximo es {}", que, v, maximo)));
        }
        Ok(v)
    }

    /// Queda algo antes del bit que cierra la unidad.
    pub fn queda(&self) -> bool {
        let Some(ultimo) = self.datos.iter().rposition(|b| *b != 0) else { return false };
        let fin = ultimo * 8 + 7 - self.datos[ultimo].trailing_zeros() as usize;
        self.en < fin
    }
}
