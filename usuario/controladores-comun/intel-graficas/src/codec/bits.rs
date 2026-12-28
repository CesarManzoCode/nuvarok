//! La lectura de las cabeceras de los flujos: bits de mayor a menor, códigos
//! Exp-Golomb y las unidades NAL de H.264 y H.265, con sus bytes de prevención
//! saltados. El flujo es de quien pide: nada se da por bueno.

use alloc::format;

use controlador::fallo::{Causa, Fallo};

/// Un flujo que no se puede leer como dice ser.
pub(crate) fn mal(que: &str) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("el flujo no se entiende: {que}"))
}

#[derive(Clone)]
pub(crate) struct Bits<'a> {
    datos: &'a [u8],
    /// El byte que se está leyendo y cuántos bits suyos van leídos.
    byte: usize,
    bit: u32,
    /// Ceros seguidos antes del byte actual.
    ceros: u32,
    /// Se saltan los 03 que van tras dos ceros (NAL).
    nal: bool,
    /// Bits leídos, sin contar los bytes saltados.
    leidos: u32,
}

impl<'a> Bits<'a> {
    pub fn nuevo(datos: &'a [u8]) -> Bits<'a> {
        Bits { datos, byte: 0, bit: 0, ceros: 0, nal: false, leidos: 0 }
    }

    /// Para el contenido de una NAL, con su cabecera.
    pub fn de_nal(datos: &'a [u8]) -> Bits<'a> {
        Bits { datos, byte: 0, bit: 0, ceros: 0, nal: true, leidos: 0 }
    }

    /// Los bits leídos, sin los bytes de prevención.
    pub fn leidos(&self) -> u32 {
        self.leidos
    }

    /// El primer byte del que no se ha leído nada.
    pub fn byte_siguiente(&self) -> usize {
        self.byte + usize::from(self.bit != 0)
    }

    pub fn u1(&mut self) -> Result<u32, Fallo> {
        let b = *self.datos.get(self.byte).ok_or_else(|| mal("se corta antes de tiempo"))?;
        let v = u32::from(b >> (7 - self.bit) & 1);
        self.bit += 1;
        self.leidos = self.leidos.saturating_add(1);
        if self.bit == 8 {
            self.bit = 0;
            self.byte += 1;
            self.ceros = if b == 0 { self.ceros.saturating_add(1) } else { 0 };
            if self.nal && self.ceros >= 2 && self.datos.get(self.byte) == Some(&3) {
                self.byte += 1;
                self.ceros = 0;
            }
        }
        Ok(v)
    }

    pub fn u(&mut self, n: u32) -> Result<u32, Fallo> {
        let mut v = 0u32;
        for _ in 0..n {
            v = v << 1 | self.u1()?;
        }
        Ok(v)
    }

    pub fn si(&mut self) -> Result<bool, Fallo> {
        Ok(self.u1()? == 1)
    }

    pub fn saltar(&mut self, n: u32) -> Result<(), Fallo> {
        for _ in 0..n {
            self.u1()?;
        }
        Ok(())
    }

    /// Exp-Golomb sin signo.
    pub fn ue(&mut self) -> Result<u32, Fallo> {
        let mut ceros = 0;
        while self.u1()? == 0 {
            ceros += 1;
            if ceros > 31 {
                return Err(mal("un código Exp-Golomb sin fin"));
            }
        }
        Ok((1u32 << ceros) - 1 + self.u(ceros)?)
    }

    /// Exp-Golomb sin signo que no puede pasar de `maximo`.
    pub fn ue_hasta(&mut self, maximo: u32, que: &str) -> Result<u32, Fallo> {
        let v = self.ue()?;
        if v > maximo {
            return Err(mal(&format!("{que} vale {v} (máximo {maximo})")));
        }
        Ok(v)
    }

    pub fn se(&mut self) -> Result<i32, Fallo> {
        let k = self.ue()?;
        let v = (k / 2 + k % 2) as i32;
        Ok(if k % 2 == 1 { v } else { -v })
    }

    pub fn se_entre(&mut self, minimo: i32, maximo: i32, que: &str) -> Result<i32, Fallo> {
        let v = self.se()?;
        if v < minimo || v > maximo {
            return Err(mal(&format!("{que} vale {v} (de {minimo} a {maximo})")));
        }
        Ok(v)
    }

    /// Queda algo antes del bit de parada (el último 1 del flujo).
    pub fn quedan_datos(&self) -> bool {
        let Some(ultimo) = self.datos.iter().rposition(|&b| b != 0) else {
            return false;
        };
        let parada = 7 - self.datos.get(ultimo).map_or(0, |b| b.trailing_zeros());
        self.byte < ultimo || (self.byte == ultimo && self.bit < parada)
    }
}

/// Las NAL de un flujo con códigos de inicio (Annex B): dónde empieza cada una
/// (su cabecera) y sus bytes, sin el código de inicio ni los ceros de detrás.
pub(crate) fn nales(datos: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let mut desde = siguiente_inicio(datos, 0);
    core::iter::from_fn(move || {
        let inicio = desde?;
        let otro = siguiente_inicio(datos, inicio);
        desde = otro;
        let mut fin = otro.map_or(datos.len(), |o| o - 3);
        while fin > inicio && datos.get(fin - 1) == Some(&0) {
            fin -= 1;
        }
        Some((inicio, datos.get(inicio..fin).unwrap_or(&[])))
    })
}

/// Dónde acaba el próximo código de inicio (00 00 01) desde `desde`.
fn siguiente_inicio(datos: &[u8], desde: usize) -> Option<usize> {
    datos.get(desde..)?.windows(3).position(|v| v == [0, 0, 1]).map(|p| desde + p + 3)
}
