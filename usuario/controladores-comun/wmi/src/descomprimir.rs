//! La compresión DS-01 (la de DoubleSpace), con la que viene el MOF binario.
//!
//! Bits de menor a mayor peso. Cada ficha empieza con dos: 1 y 2 son un byte
//! literal (7 bits más, con y sin el alto); 0 y 3, una copia de lo ya escrito,
//! con la distancia en 6, 8 o 12 bits y el largo en un código de prefijo. La
//! distancia 0x113f es una marca, que además cierra el bloque.

use alloc::vec::Vec;

use controlador::Fallo;

const MARCA: usize = 0x113f;

struct Bits<'a> {
    datos: &'a [u8],
    en: usize,
}

impl Bits<'_> {
    /// Los siguientes 24 bits sin consumirlos; lo que falta son ceros.
    fn ver(&self) -> u32 {
        let byte = self.en / 8;
        let palabra = (0..4).fold(0u32, |a, i| a | (u32::from(self.datos.get(byte + i).copied().unwrap_or(0)) << (8 * i)));
        palabra >> (self.en % 8)
    }

    fn tomar(&mut self, n: usize) -> u32 {
        let v = self.ver() & ((1u32 << n) - 1);
        self.en += n;
        v
    }

    fn quedan(&self) -> bool {
        self.en < self.datos.len().saturating_mul(8)
    }

    /// El largo de una copia más uno.
    fn largo(&mut self) -> Option<usize> {
        let u = self.ver();
        // Ceros por delante hasta el primer uno: dicen cuántos bits de valor.
        let ceros = u.trailing_zeros().min(9) as usize;
        if ceros <= 7 {
            // `ceros` ceros, un uno y `ceros` bits de valor: 2^ceros + 2 + valor.
            self.en += ceros + 1;
            let v = self.tomar(ceros) as usize;
            return Some((1usize << ceros) + 2 + v);
        }
        self.en += 8;
        if self.tomar(1) == 1 {
            return Some(self.tomar(8) as usize + 258);
        }
        None
    }
}

/// Descomprime `entrada` en exactamente `largo` bytes como mucho.
pub fn descomprimir(entrada: &[u8], largo: usize) -> Result<Vec<u8>, Fallo> {
    let mal = |que: &str| Fallo::protocolo(alloc::format!("MOF comprimido: {}", que));
    let mut bits = Bits { datos: entrada, en: 0 };
    if bits.tomar(16) != 0x5344 {
        return Err(mal("sin la firma DS"));
    }
    bits.tomar(16); // versión
    let mut salida: Vec<u8> = Vec::new();
    salida.try_reserve_exact(largo).map_err(|_| mal("no cabe en memoria"))?;
    while salida.len() < largo && bits.quedan() {
        let distancia = match bits.tomar(2) {
            1 => {
                let b = bits.tomar(7) as u8 | 0x80;
                salida.push(b);
                continue;
            }
            2 => {
                salida.push(bits.tomar(7) as u8);
                continue;
            }
            0 => bits.tomar(6) as usize,
            _ => {
                if bits.tomar(1) == 1 {
                    bits.tomar(12) as usize + 320
                } else {
                    bits.tomar(8) as usize + 64
                }
            }
        };
        if distancia == MARCA {
            if salida.len() % 512 != 0 {
                return Err(mal("una marca fuera de sitio"));
            }
            continue;
        }
        // `largo` da el largo más uno que hay que copiar.
        let cuantos = bits.largo().and_then(|n| n.checked_sub(1)).ok_or_else(|| mal("un largo que no existe"))?;
        if distancia == 0 || distancia > salida.len() {
            return Err(mal("una copia de antes del principio"));
        }
        if cuantos > largo - salida.len() {
            return Err(mal("se pasa del tamaño declarado"));
        }
        for _ in 0..cuantos {
            let b = salida[salida.len() - distancia];
            salida.push(b);
        }
    }
    Ok(salida)
}
