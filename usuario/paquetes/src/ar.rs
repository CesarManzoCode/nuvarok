//! El formato `ar` (el de los .deb), con los nombres largos de GNU y de BSD.

use alloc::vec::Vec;

use crate::fuente::Fuente;
use crate::{Error, Leer};

const NOMBRES_MAXIMOS: u64 = 1 << 20;

pub struct Miembro {
    /// Solo el nombre, sin directorios.
    pub nombre: Vec<u8>,
    pub tamano: u64,
    pub modificado: u64,
    pub uid: u32,
    pub gid: u32,
    pub modo: u32,
}

pub struct Ar<L: Leer> {
    fuente: Fuente<L>,
    empezado: bool,
    falta: u64,
    relleno: bool,
    largos: Vec<u8>,
}

fn numero(campo: &[u8], base: u32) -> Result<u64, Error> {
    let mut n = 0u64;
    for &c in campo.iter().take_while(|&&c| c != b' ') {
        let d = char::from(c).to_digit(base).ok_or(Error::Datos("ar: número inválido"))?;
        n = n
            .checked_mul(u64::from(base))
            .and_then(|n| n.checked_add(u64::from(d)))
            .ok_or(Error::Datos("ar: número demasiado grande"))?;
    }
    Ok(n)
}

impl<L: Leer> Ar<L> {
    pub fn nuevo(origen: L) -> Ar<L> {
        Ar { fuente: Fuente::nueva(origen), empezado: false, falta: 0, relleno: false, largos: Vec::new() }
    }

    /// El miembro que sigue (su contenido se lee con `Leer`); `None` al final.
    pub fn siguiente(&mut self) -> Result<Option<Miembro>, Error> {
        if !self.empezado {
            if &self.fuente.tomar::<8>()? != b"!<arch>\n" {
                return Err(Error::Datos("ar: falta la firma"));
            }
            self.empezado = true;
        }
        loop {
            self.fuente.saltar(self.falta)?;
            self.falta = 0;
            // El relleno del último puede faltar.
            if core::mem::take(&mut self.relleno) {
                self.fuente.byte()?;
            }
            if self.fuente.terminada()? {
                return Ok(None);
            }
            let c: [u8; 60] = self.fuente.tomar()?;
            if &c[58..] != b"`\n" {
                return Err(Error::Datos("ar: cabecera de miembro inválida"));
            }
            let mut tamano = numero(&c[48..58], 10)?;
            self.relleno = tamano % 2 == 1;
            let mut nombre: &[u8] = &c[..16];
            while let [resto @ .., b' '] = nombre {
                nombre = resto;
            }
            let nombre = if nombre == b"//" {
                if tamano > NOMBRES_MAXIMOS {
                    return Err(Error::Limite("ar: tabla de nombres demasiado grande"));
                }
                self.fuente.tomar_en(&mut self.largos, tamano as usize)?;
                continue;
            } else if nombre == b"/" || nombre == b"/SYM64/" {
                self.falta = tamano;
                continue;
            } else if let Some(n) = nombre.strip_prefix(b"#1/") {
                let n = numero(n, 10)?;
                if n > 4096 || n > tamano {
                    return Err(Error::Datos("ar: nombre largo inválido"));
                }
                let mut largo = Vec::new();
                self.fuente.tomar_en(&mut largo, n as usize)?;
                tamano -= n;
                largo.retain(|&b| b != 0);
                largo
            } else if let Some(n) = nombre.strip_prefix(b"/") {
                let n = usize::try_from(numero(n, 10)?).ok();
                let resto = n.and_then(|n| self.largos.get(n..)).ok_or(Error::Datos("ar: nombre fuera de la tabla"))?;
                let resto = resto.split(|&b| b == b'\n').next().unwrap_or_default();
                resto.strip_suffix(b"/").unwrap_or(resto).to_vec()
            } else {
                nombre.strip_suffix(b"/").unwrap_or(nombre).to_vec()
            };
            if nombre.is_empty() || nombre == b"." || nombre == b".." || nombre.contains(&b'/') || nombre.contains(&0) {
                return Err(Error::Datos("ar: nombre de miembro inválido"));
            }
            self.falta = tamano;
            return Ok(Some(Miembro {
                nombre,
                tamano,
                modificado: numero(&c[16..28], 10)?,
                uid: numero(&c[28..34], 10)? as u32,
                gid: numero(&c[34..40], 10)? as u32,
                modo: numero(&c[40..48], 8)? as u32,
            }));
        }
    }
}

impl<L: Leer> Leer for Ar<L> {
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
        Ok(n)
    }
}
