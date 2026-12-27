//! Las páginas de 4 KiB que el firmware pide prestadas para su contexto. Las da
//! este controlador en bloques que guarda enteros hasta que el aparato las
//! devuelve todas o se reinicia.

use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use controlador::pci::{Coherente, Dma};
use controlador::{Causa, Fallo};

const PAGINA: usize = 4096;
const POR_BLOQUE: usize = 32;
/// Más de lo que pide ningún firmware para una sola función (512 MiB).
const TOPE: usize = 1 << 17;

#[derive(Default)]
pub struct Paginas {
    bloques: Vec<Coherente>,
    libres: Vec<u64>,
    /// Las que tiene el firmware.
    dadas: BTreeSet<u64>,
}

impl Paginas {
    /// `n` páginas para prestar.
    pub fn tomar(&mut self, dma: &Dma, n: usize) -> Result<Vec<u64>, Fallo> {
        if self.dadas.len().saturating_add(n) > TOPE {
            return Err(Fallo::nuevo(Causa::Protocolo, "el firmware pide más páginas de las razonables"));
        }
        while self.libres.len() < n {
            let bloque = dma.coherente(POR_BLOQUE * PAGINA)?;
            self.libres.extend((0..POR_BLOQUE).map(|i| bloque.bus_en(i * PAGINA)));
            self.bloques.push(bloque);
        }
        let salen = self.libres.split_off(self.libres.len() - n);
        self.dadas.extend(salen.iter().copied());
        Ok(salen)
    }

    /// El firmware devolvió una (o no llegó a recibirla). Una que no tenía se
    /// ignora.
    pub fn devuelta(&mut self, bus: u64) {
        if self.dadas.remove(&bus) {
            self.libres.push(bus);
        }
    }

    pub fn prestadas(&self) -> usize {
        self.dadas.len()
    }
}
