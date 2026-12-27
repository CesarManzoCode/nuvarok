//! Los diccionarios `NVD1` (claves ordenadas, cada una con sus candidatas y su
//! costo) y la división de un texto en las palabras de menor costo total.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug)]
pub struct Diccionario(pub &'static str);

/// Lo que cuesta cada palabra además de lo suyo: así se prefieren las largas.
const POR_PALABRA: u32 = 2000;
/// Lo que cuesta un carácter que no está en ninguna.
const DESCONOCIDO: u32 = 40000;
/// Bytes de la clave más larga que se busca.
const CLAVE_MAS_LARGA: usize = 48;

impl Diccionario {
    /// La parte de `teclado.dat`; vacía si no están los datos.
    fn datos(&self) -> &'static [u8] {
        crate::datos::parte(self.0)
    }

    pub fn hay(&self) -> bool {
        self.cuantas() > 0
    }

    fn cuantas(&self) -> usize {
        self.datos().get(4..8).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes) as usize
    }

    /// La clave `i` y lo que sigue de su registro.
    fn registro(&self, i: usize) -> Option<(&'static [u8], &'static [u8])> {
        let cuantas = self.cuantas();
        if i >= cuantas {
            return None;
        }
        let en = 8 + i * 4;
        let desde = u32::from_le_bytes(self.datos().get(en..en + 4)?.try_into().ok()?) as usize;
        let r = self.datos().get((8 + cuantas * 4).checked_add(desde)?..)?;
        let (&n, r) = r.split_first()?;
        r.split_at_checked(usize::from(n))
    }

    /// Las candidatas de una clave, de la más común a la menos, con su costo.
    pub fn buscar(&self, clave: &str) -> Vec<(u32, &'static str)> {
        let (mut a, mut b) = (0, self.cuantas());
        while a < b {
            let m = a + (b - a) / 2;
            match self.registro(m) {
                Some((k, _)) if k < clave.as_bytes() => a = m + 1,
                _ => b = m,
            }
        }
        let Some((k, mut r)) = self.registro(a) else { return Vec::new() };
        if k != clave.as_bytes() {
            return Vec::new();
        }
        let Some((&n, resto)) = r.split_first() else { return Vec::new() };
        r = resto;
        let mut v = Vec::with_capacity(usize::from(n));
        for _ in 0..n {
            let [c0, c1, largo, resto @ ..] = r else { break };
            let Some((t, resto)) = resto.split_at_checked(usize::from(*largo)) else { break };
            if let Ok(t) = core::str::from_utf8(t) {
                v.push((u32::from(u16::from_le_bytes([*c0, *c1])), t));
            }
            r = resto;
        }
        v
    }

    /// Divide `texto` en palabras: (byte donde acaba cada una, la palabra).
    pub fn dividir(&self, texto: &str) -> Vec<(usize, String)> {
        let cortes: Vec<usize> = texto.char_indices().map(|c| c.0).chain([texto.len()]).collect();
        // Por cada corte: costo hasta él, de dónde se viene y con qué palabra.
        let mut mejor: Vec<(u32, usize, Option<&'static str>)> = alloc::vec![(u32::MAX, 0, None); cortes.len()];
        mejor[0].0 = 0;
        for i in 0..cortes.len().saturating_sub(1) {
            let hasta_aqui = mejor[i].0;
            for j in i + 1..cortes.len() {
                let trozo = &texto[cortes[i]..cortes[j]];
                if trozo.len() > CLAVE_MAS_LARGA {
                    break;
                }
                let palabra = self.buscar(trozo).first().copied();
                let costo = match palabra {
                    Some((c, _)) => c.saturating_add(POR_PALABRA),
                    None if j == i + 1 => DESCONOCIDO,
                    None => continue,
                };
                let total = hasta_aqui.saturating_add(costo);
                if total < mejor[j].0 {
                    mejor[j] = (total, i, palabra.map(|p| p.1));
                }
            }
        }
        let mut v = Vec::new();
        let mut j = cortes.len() - 1;
        while j > 0 {
            let (_, i, palabra) = mejor[j];
            let trozo = &texto[cortes[i]..cortes[j]];
            v.push((cortes[j], String::from(palabra.unwrap_or(trozo))));
            j = i;
        }
        v.reverse();
        v
    }
}
