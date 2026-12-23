//! cpio: `newc` (070701), con suma (070702) y el antiguo de POSIX (070707).

use alloc::vec::Vec;

use crate::entrada::{Entrada, Tiempo, Tipo};
use crate::fuente::Fuente;
use crate::{Error, Leer, rutas};

pub struct Cpio<L: Leer> {
    fuente: Fuente<L>,
    falta: u64,
    relleno: u64,
    /// La suma que queda por comprobar (la esperada y la que va).
    suma: Option<(u32, u32)>,
    fin: bool,
}

fn numero(campo: &[u8], base: u32) -> Result<u64, Error> {
    let mut n = 0u64;
    for &c in campo {
        let d = char::from(c).to_digit(base).ok_or(Error::Datos("cpio: número inválido"))?;
        n = n * u64::from(base) + u64::from(d);
    }
    Ok(n)
}

fn relleno_a_4(n: u64) -> u64 {
    (4 - n % 4) % 4
}

impl<L: Leer> Cpio<L> {
    pub fn nuevo(origen: L) -> Cpio<L> {
        Cpio { fuente: Fuente::nueva(origen), falta: 0, relleno: 0, suma: None, fin: false }
    }

    fn gastar_resto(&mut self) -> Result<(), Error> {
        let mut trozo = [0u8; 4096];
        if self.suma.is_some() {
            while self.leer(&mut trozo)? > 0 {}
        }
        self.fuente.saltar(self.falta + self.relleno)?;
        self.falta = 0;
        self.relleno = 0;
        Ok(())
    }

    /// La entrada que sigue; el contenido de un archivo se lee con `Leer`.
    pub fn siguiente(&mut self) -> Result<Option<Entrada>, Error> {
        if self.fin {
            return Ok(None);
        }
        self.gastar_resto()?;
        let magia: [u8; 6] = self.fuente.tomar()?;
        let mut e = Entrada::default();
        let (modo, tamano, largo_nombre, nuevo, suma);
        match &magia {
            b"070701" | b"070702" => {
                let c: [u8; 104] = self.fuente.tomar()?;
                let campo = |i: usize| numero(&c[8 * i..8 * i + 8], 16);
                e.nodo = campo(0)?;
                modo = campo(1)? as u32;
                e.uid = campo(2)?;
                e.gid = campo(3)?;
                e.enlaces = campo(4)? as u32;
                e.modificado = Tiempo { segundos: campo(5)? as i64, nanosegundos: 0 };
                tamano = campo(6)?;
                e.aparato = (campo(7)? << 32) | campo(8)?;
                e.mayor = campo(9)? as u32;
                e.menor = campo(10)? as u32;
                largo_nombre = campo(11)?;
                suma = (magia[5] == b'2').then_some(campo(12)? as u32);
                nuevo = true;
            }
            b"070707" => {
                let c: [u8; 70] = self.fuente.tomar()?;
                let campo = |i: usize, n: usize| numero(&c[i..i + n], 8);
                e.aparato = campo(0, 6)?;
                e.nodo = campo(6, 6)?;
                modo = campo(12, 6)? as u32;
                e.uid = campo(18, 6)?;
                e.gid = campo(24, 6)?;
                e.enlaces = campo(30, 6)? as u32;
                let aparato = campo(36, 6)?;
                e.mayor = (aparato >> 8) as u32;
                e.menor = (aparato & 0xff) as u32;
                e.modificado = Tiempo { segundos: campo(42, 11)? as i64, nanosegundos: 0 };
                largo_nombre = campo(53, 6)?;
                tamano = campo(59, 11)?;
                suma = None;
                nuevo = false;
            }
            _ => return Err(Error::Datos("cpio: falta la firma de la cabecera")),
        }
        if largo_nombre == 0 || largo_nombre > 4096 {
            return Err(Error::Datos("cpio: largo de nombre inválido"));
        }
        let mut nombre = Vec::new();
        self.fuente.tomar_en(&mut nombre, largo_nombre as usize)?;
        if nombre.pop() != Some(0) {
            return Err(Error::Datos("cpio: nombre sin terminar"));
        }
        if nuevo {
            self.fuente.saltar(relleno_a_4(110 + largo_nombre))?;
        }
        if nombre == b"TRAILER!!!" {
            self.fin = true;
            self.fuente.agotar()?;
            return Ok(None);
        }
        e.ruta = rutas::sanear(&nombre)?;
        e.modo = modo & 0o7777;
        e.tipo = match modo & 0o170000 {
            0o040000 => Tipo::Directorio,
            0o100000 => Tipo::Archivo,
            0o120000 => Tipo::Simbolico,
            0o020000 => Tipo::Caracter,
            0o060000 => Tipo::Bloque,
            0o010000 => Tipo::Tuberia,
            0o140000 => Tipo::Enchufe,
            _ => return Err(Error::Datos("cpio: tipo de archivo desconocido")),
        };
        if e.ruta.is_empty() && e.tipo != Tipo::Directorio {
            return Err(Error::Datos("cpio: entrada sin nombre"));
        }
        self.falta = tamano;
        self.relleno = if nuevo { relleno_a_4(tamano) } else { 0 };
        self.suma = suma.map(|s| (s, 0));
        if e.tipo == Tipo::Simbolico {
            if tamano == 0 || tamano > 4096 {
                return Err(Error::Datos("cpio: destino de enlace inválido"));
            }
            let mut destino = alloc::vec![0u8; tamano as usize];
            self.leer_exacto(&mut destino)?;
            if destino.contains(&0) {
                return Err(Error::Datos("cpio: destino de enlace inválido"));
            }
            e.destino = destino;
        } else if e.tipo == Tipo::Archivo {
            e.tamano = tamano;
        }
        Ok(Some(e))
    }
}

impl<L: Leer> Leer for Cpio<L> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error> {
        let n = self.falta.min(destino.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        let n = self.fuente.leer(&mut destino[..n])?;
        if n == 0 {
            return Err(Error::Cortado);
        }
        self.falta -= n as u64;
        if let Some((esperada, va)) = &mut self.suma {
            *va = destino[..n].iter().fold(*va, |s, &b| s.wrapping_add(u32::from(b)));
            if self.falta == 0 {
                if esperada != va {
                    return Err(Error::Datos("cpio: la suma del archivo no coincide"));
                }
                self.suma = None;
            }
        }
        Ok(n)
    }
}
