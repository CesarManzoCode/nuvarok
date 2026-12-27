//! Los bytes de un documento (lo que se va a imprimir o lo escaneado) en trozos, sin
//! reubicar nunca: crece sin duplicarse y, si no hay memoria, se dice.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Lo más que se guarda de un documento.
pub const MAX_DOCUMENTO: usize = 512 << 20;
const TROZO: usize = 256 * 1024;

/// Adonde va lo que se genera para un equipo.
pub trait Salida {
    fn poner(&mut self, datos: &[u8]) -> Result<(), String>;
}

/// Clonarlo no copia los bytes: los trozos se comparten mientras nadie agregue.
#[derive(Default, Clone)]
pub struct Documento {
    trozos: Vec<Arc<Vec<u8>>>,
    largo: usize,
}

impl Documento {
    pub fn largo(&self) -> usize {
        self.largo
    }

    pub fn agregar(&mut self, mut datos: &[u8]) -> Result<(), String> {
        let total = self.largo.checked_add(datos.len()).filter(|&n| n <= MAX_DOCUMENTO);
        let total = total.ok_or_else(|| format!("el documento pasa de {} MiB", MAX_DOCUMENTO >> 20))?;
        while !datos.is_empty() {
            if self.trozos.last().is_none_or(|t| t.len() >= TROZO) {
                let mut nuevo = Vec::new();
                nuevo.try_reserve_exact(TROZO).map_err(|_| format!("sin memoria con {} bytes del documento", self.largo))?;
                self.trozos.try_reserve(1).map_err(|_| format!("sin memoria con {} bytes del documento", self.largo))?;
                self.trozos.push(Arc::new(nuevo));
            }
            let Some(ultimo) = self.trozos.last_mut() else { break };
            let ultimo = Arc::make_mut(ultimo);
            let n = datos.len().min(TROZO.saturating_sub(ultimo.len()));
            let (ya, resto) = datos.split_at(n);
            ultimo.extend_from_slice(ya);
            datos = resto;
        }
        self.largo = total;
        Ok(())
    }

    /// Copia desde `desde` lo que quepa en `destino`; devuelve cuántos.
    pub fn copiar(&self, desde: usize, destino: &mut [u8]) -> usize {
        let mut hecho = 0;
        // Todos los trozos menos el último están llenos.
        let mut i = desde / TROZO;
        let mut dentro = desde % TROZO;
        while hecho < destino.len() {
            let Some(t) = self.trozos.get(i).and_then(|t| t.get(dentro..)) else { break };
            let n = t.len().min(destino.len() - hecho);
            if n == 0 {
                break;
            }
            destino[hecho..hecho + n].copy_from_slice(&t[..n]);
            hecho += n;
            i += 1;
            dentro = 0;
        }
        hecho
    }

    pub fn trozos(&self) -> impl Iterator<Item = &[u8]> {
        self.trozos.iter().map(|t| t.as_slice())
    }

    /// Los primeros bytes, para reconocer el formato.
    pub fn principio(&self) -> &[u8] {
        self.trozos.first().map_or(&[], |t| &t[..t.len().min(64)])
    }

    /// Todo junto (solo para lo que cabe de sobra: respuestas XML, texto).
    pub fn junto(&self, tope: usize) -> Result<Vec<u8>, String> {
        if self.largo > tope {
            return Err(format!("{} bytes cuando como mucho se esperaban {}", self.largo, tope));
        }
        let mut v = Vec::new();
        v.try_reserve_exact(self.largo).map_err(|_| format!("sin memoria para {} bytes", self.largo))?;
        for t in &self.trozos {
            v.extend_from_slice(t);
        }
        Ok(v)
    }
}

impl Salida for Documento {
    fn poner(&mut self, datos: &[u8]) -> Result<(), String> {
        self.agregar(datos)
    }
}
