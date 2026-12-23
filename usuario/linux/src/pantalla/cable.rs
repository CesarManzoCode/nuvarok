//! El formato de Wayland: cada mensaje es el número del objeto, el largo y la
//! operación, y los argumentos en palabras de 32 bits. Todo lo que manda el
//! cliente se comprueba antes de usarlo.

use alloc::string::String;
use alloc::vec::Vec;

/// Lo más que mide un mensaje (el de la biblioteca de referencia).
pub const MAXIMO_MENSAJE: usize = 4096;
/// Coordenadas y medidas que se aceptan: con ellas las sumas no desbordan.
pub const MAXIMO_COORDENADA: i32 = 1 << 20;

/// Un error de protocolo: se le manda al cliente y se le desconecta.
#[derive(Clone, Copy, Debug)]
pub struct Fallo {
    pub objeto: u32,
    pub codigo: u32,
    pub texto: &'static str,
}

/// Errores de `wl_display`.
pub mod error {
    pub const OBJETO: u32 = 0;
    pub const METODO: u32 = 1;
    pub const MEMORIA: u32 = 2;
    pub const INTERNO: u32 = 3;
}

/// Los argumentos de un mensaje.
pub struct Args<'a> {
    datos: &'a [u8],
    objeto: u32,
}

impl<'a> Args<'a> {
    pub fn nuevos(objeto: u32, datos: &'a [u8]) -> Args<'a> {
        Args { datos, objeto }
    }

    pub fn mal(&self) -> Fallo {
        Fallo { objeto: self.objeto, codigo: error::METODO, texto: "argumentos mal formados" }
    }

    pub fn u32(&mut self) -> Result<u32, Fallo> {
        let (cabeza, resto) = self.datos.split_first_chunk::<4>().ok_or_else(|| self.mal())?;
        self.datos = resto;
        Ok(u32::from_le_bytes(*cabeza))
    }

    pub fn i32(&mut self) -> Result<i32, Fallo> {
        self.u32().map(|v| v as i32)
    }

    /// Una coordenada o medida, acotada.
    pub fn medida(&mut self) -> Result<i32, Fallo> {
        self.i32().map(|v| v.clamp(-MAXIMO_COORDENADA, MAXIMO_COORDENADA))
    }

    fn trozo(&mut self) -> Result<&'a [u8], Fallo> {
        let n = self.u32()? as usize;
        if n > MAXIMO_MENSAJE {
            return Err(self.mal());
        }
        let (cabeza, resto) = self.datos.split_at_checked(n.next_multiple_of(4)).ok_or_else(|| self.mal())?;
        self.datos = resto;
        cabeza.get(..n).ok_or_else(|| self.mal())
    }

    /// Texto que puede faltar.
    pub fn texto_opcional(&mut self) -> Result<Option<String>, Fallo> {
        match self.trozo()?.split_last() {
            None => Ok(None),
            Some((0, t)) => Ok(Some(String::from_utf8_lossy(t).into_owned())),
            Some(_) => Err(self.mal()),
        }
    }

    pub fn texto(&mut self) -> Result<String, Fallo> {
        self.texto_opcional()?.ok_or_else(|| self.mal())
    }
}

/// Un mensaje que se está armando para el cliente.
pub struct Mensaje(Vec<u8>);

impl Mensaje {
    pub fn nuevo(objeto: u32, operacion: u16) -> Mensaje {
        let mut v = Vec::with_capacity(32);
        v.extend_from_slice(&objeto.to_le_bytes());
        v.extend_from_slice(&u32::from(operacion).to_le_bytes());
        Mensaje(v)
    }

    pub fn u32(mut self, v: u32) -> Mensaje {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn i32(self, v: i32) -> Mensaje {
        self.u32(v as u32)
    }

    /// Un `fixed` de 24.8 a partir de un entero.
    pub fn fijo(self, v: i32) -> Mensaje {
        self.i32(v.saturating_mul(256))
    }

    pub fn texto(mut self, t: &str) -> Mensaje {
        let mut n = t.len().min(MAXIMO_MENSAJE / 2);
        while !t.is_char_boundary(n) {
            n -= 1;
        }
        self = self.u32(n as u32 + 1);
        self.0.extend_from_slice(&t.as_bytes()[..n]);
        self.0.resize(self.0.len() + 4 - n % 4, 0);
        self
    }

    pub fn arreglo(mut self, v: &[u32]) -> Mensaje {
        self = self.u32(v.len() as u32 * 4);
        v.iter().for_each(|x| self.0.extend_from_slice(&x.to_le_bytes()));
        self
    }

    /// Los bytes, con el largo puesto.
    pub fn cerrar(mut self) -> Vec<u8> {
        let largo = (self.0.len() as u32) << 16;
        if let Some(c) = self.0.get_mut(4..8) {
            let operacion = u32::from_le_bytes([c[0], c[1], c[2], c[3]]) & 0xffff;
            c.copy_from_slice(&(largo | operacion).to_le_bytes());
        }
        self.0
    }
}
