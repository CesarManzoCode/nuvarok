//! Gzip en flujo (RFC 1952), con varios miembros seguidos.

use alloc::vec::Vec;

use compresion::sumas::crc32;
use compresion::zlib::Inflador;

use crate::fuente::Fuente;
use crate::{Error, Leer};

/// Lo que deflate puede mirar atrás.
const VENTANA: usize = 32 * 1024;

struct Miembro {
    inflador: Inflador,
    crc: u32,
    largo: u32,
}

pub struct Gzip<L: Leer> {
    fuente: Fuente<L>,
    salida: Vec<u8>,
    entregado: usize,
    miembro: Option<Miembro>,
    hubo_miembro: bool,
    fin: bool,
}

impl<L: Leer> Gzip<L> {
    pub fn nuevo(origen: L) -> Gzip<L> {
        Gzip { fuente: Fuente::nueva(origen), salida: Vec::new(), entregado: 0, miembro: None, hubo_miembro: false, fin: false }
    }

    fn empezar_miembro(&mut self) -> Result<(), Error> {
        if self.fuente.terminada()? {
            if !self.hubo_miembro {
                return Err(Error::Datos("gzip: no hay ningún miembro"));
            }
            self.fin = true;
            return Ok(());
        }
        if self.hubo_miembro && self.fuente.mirar()? == Some(0) {
            self.fuente.solo_ceros()?;
            self.fin = true;
            return Ok(());
        }
        let c: [u8; 10] = self.fuente.tomar()?;
        if c[..3] != [0x1f, 0x8b, 8] || c[3] & 0xe0 != 0 {
            return Err(Error::Datos("gzip: cabecera que no es de gzip con deflate"));
        }
        let banderas = c[3];
        let mut suma = crc32(0, &c);
        if banderas & 4 != 0 {
            let n: [u8; 2] = self.fuente.tomar()?;
            suma = crc32(suma, &n);
            for _ in 0..u16::from_le_bytes(n) {
                suma = crc32(suma, &[self.fuente.byte_obligado()?]);
            }
        }
        // Nombre y comentario, terminados en cero.
        for bandera in [8, 16] {
            if banderas & bandera != 0 {
                loop {
                    let b = self.fuente.byte_obligado()?;
                    suma = crc32(suma, &[b]);
                    if b == 0 {
                        break;
                    }
                }
            }
        }
        if banderas & 2 != 0 && u16::from_le_bytes(self.fuente.tomar()?) != suma as u16 {
            return Err(Error::Datos("gzip: la suma de la cabecera no coincide"));
        }
        self.salida.clear();
        self.entregado = 0;
        self.miembro = Some(Miembro { inflador: Inflador::nuevo(), crc: 0, largo: 0 });
        self.hubo_miembro = true;
        Ok(())
    }

    fn avanzar(&mut self) -> Result<(), Error> {
        let Some(m) = self.miembro.as_mut() else { return self.empezar_miembro() };
        if self.salida.len() > 8 * VENTANA {
            self.salida.drain(..self.salida.len() - VENTANA);
        }
        let antes = self.salida.len();
        self.entregado = antes;
        let mut fallo = None;
        let fuente = &mut self.fuente;
        let mut pedir = || match fuente.byte() {
            Ok(b) => b,
            Err(e) => {
                fallo = Some(e);
                None
            }
        };
        let fin = m.inflador.producir(&mut pedir, &mut self.salida, antes + 2 * VENTANA, usize::MAX);
        if let Some(e) = fallo {
            return Err(e);
        }
        let fin = fin.map_err(Error::Datos)?;
        let nuevo = &self.salida[antes..];
        m.crc = crc32(m.crc, nuevo);
        m.largo = m.largo.wrapping_add(nuevo.len() as u32);
        if fin {
            let (crc, largo) = (u32::from_le_bytes(self.fuente.tomar()?), u32::from_le_bytes(self.fuente.tomar()?));
            if crc != m.crc || largo != m.largo {
                return Err(Error::Datos("gzip: la suma o el largo no coinciden con lo descomprimido"));
            }
            self.miembro = None;
        }
        Ok(())
    }
}

impl<L: Leer> Leer for Gzip<L> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error> {
        if destino.is_empty() {
            return Ok(0);
        }
        while self.entregado == self.salida.len() {
            if self.fin {
                return Ok(0);
            }
            self.avanzar()?;
        }
        let n = destino.len().min(self.salida.len() - self.entregado);
        destino[..n].copy_from_slice(&self.salida[self.entregado..self.entregado + n]);
        self.entregado += n;
        Ok(n)
    }
}
