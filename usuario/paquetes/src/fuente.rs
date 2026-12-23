//! La lectura con búfer que comparten descompresores y archivadores.

use alloc::vec;
use alloc::vec::Vec;

use crate::{Error, Leer};

pub(crate) struct Fuente<L> {
    origen: L,
    bufer: Vec<u8>,
    ini: usize,
    fin: usize,
}

impl<L: Leer> Fuente<L> {
    pub fn nueva(origen: L) -> Fuente<L> {
        Fuente { origen, bufer: vec![0; 32 * 1024], ini: 0, fin: 0 }
    }

    /// Lo que hay en el búfer, llenándolo si está vacío; vacío es el fin.
    fn disponible(&mut self) -> Result<&[u8], Error> {
        if self.ini == self.fin {
            self.ini = 0;
            self.fin = 0;
            let n = self.origen.leer(&mut self.bufer)?;
            if n > self.bufer.len() {
                return Err(Error::Datos("la fuente dice haber leído de más"));
            }
            self.fin = n;
        }
        Ok(&self.bufer[self.ini..self.fin])
    }

    pub fn terminada(&mut self) -> Result<bool, Error> {
        Ok(self.disponible()?.is_empty())
    }

    /// El byte que viene, sin gastarlo.
    pub fn mirar(&mut self) -> Result<Option<u8>, Error> {
        Ok(self.disponible()?.first().copied())
    }

    pub fn byte(&mut self) -> Result<Option<u8>, Error> {
        let b = self.mirar()?;
        self.ini += usize::from(b.is_some());
        Ok(b)
    }

    pub fn byte_obligado(&mut self) -> Result<u8, Error> {
        self.byte()?.ok_or(Error::Cortado)
    }

    pub fn tomar<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let mut r = [0; N];
        self.leer_exacto(&mut r)?;
        Ok(r)
    }

    /// Deja en `destino` exactamente `n` bytes. Quien llama ya puso tope a `n`.
    pub fn tomar_en(&mut self, destino: &mut Vec<u8>, n: usize) -> Result<(), Error> {
        destino.clear();
        destino.try_reserve(n).map_err(|_| Error::Memoria)?;
        destino.resize(n, 0);
        self.leer_exacto(destino)
    }

    pub fn saltar(&mut self, mut n: u64) -> Result<(), Error> {
        while n > 0 {
            let hay = self.disponible()?.len();
            if hay == 0 {
                return Err(Error::Cortado);
            }
            let paso = n.min(hay as u64);
            self.ini += paso as usize;
            n -= paso;
        }
        Ok(())
    }

    /// Gasta lo que quede, comprobando que todo es cero.
    pub fn solo_ceros(&mut self) -> Result<(), Error> {
        loop {
            let d = self.disponible()?;
            if d.is_empty() {
                return Ok(());
            }
            if d.iter().any(|&b| b != 0) {
                return Err(Error::Datos("hay datos de sobra después del final"));
            }
            self.ini = self.fin;
        }
    }

    /// Lee hasta el final y lo tira: así quien va por debajo (un
    /// descompresor) comprueba sus sumas.
    pub fn agotar(&mut self) -> Result<(), Error> {
        while !self.disponible()?.is_empty() {
            self.ini = self.fin;
        }
        Ok(())
    }
}

impl<L: Leer> Leer for Fuente<L> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error> {
        let d = self.disponible()?;
        let n = d.len().min(destino.len());
        destino[..n].copy_from_slice(&d[..n]);
        self.ini += n;
        Ok(n)
    }
}
