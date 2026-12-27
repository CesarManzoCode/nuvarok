//! Cómo se le pregunta al servicio: mensajes con una operación (`u32`) y un texto;
//! contesta un estado (`i32`: 0 o `-(Error)`) y un texto.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::canal::Adjunto;
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error};

pub const NOMBRE_CANAL: &str = "buses";
pub const NOMBRE_CANAL_ADMINISTRADOR: &str = "administrador";

pub mod operacion {
    /// Todo lo que el servicio sabe de sus familias, controladores y aparatos.
    pub const ESTADO: u32 = 1;
    /// Una orden: `<familia> <orden…>`; `<familia> ayuda` las lista.
    pub const ORDEN: u32 = 2;
    /// Otra conexión: el canal va adjunto.
    pub const CONECTAR: u32 = 3;
    /// Una conexión con el protocolo propio de una familia: su nombre y el canal
    /// adjunto.
    pub const CONECTAR_FAMILIA: u32 = 4;
    /// Dónde guarda lo suyo una familia: su nombre y un canal con `archivos`
    /// adjunto.
    pub const ALMACEN: u32 = 5;
}

/// Bytes de texto de una respuesta como mucho.
pub const MAX_TEXTO: usize = 32 * 1024;

/// Las órdenes esperan al aparato.
const PLAZO: Duracion = Duracion::desde_s(20);

pub(crate) fn armar(estado: i32, texto: &str) -> Vec<u8> {
    let mut corte = texto.len().min(MAX_TEXTO);
    while !texto.is_char_boundary(corte) {
        corte -= 1;
    }
    let mut b = estado.to_le_bytes().to_vec();
    b.extend_from_slice(&texto.as_bytes()[..corte]);
    b
}

/// La operación y su texto.
pub(crate) fn partir(datos: &[u8]) -> Option<(u32, &str)> {
    let (n, resto) = datos.split_first_chunk::<4>()?;
    Some((u32::from_le_bytes(*n), core::str::from_utf8(resto).ok()?))
}

/// Una conexión con el servicio.
pub struct Cliente {
    canal: Canal,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal }
    }

    fn llamar(&self, operacion: u32, texto: &str, adjunto: &[Adjunto<'_>]) -> Result<String, Error> {
        let mut b = operacion.to_le_bytes().to_vec();
        b.extend_from_slice(texto.as_bytes());
        let m = self.canal.llamar_con_manijas(&b, adjunto, plazo_en(PLAZO))?;
        let (estado, texto) = m.datos.split_first_chunk::<4>().ok_or(Error::FormatoInvalido)?;
        nv::interfaz::resultado(i64::from(i32::from_le_bytes(*estado)))?;
        Ok(String::from(String::from_utf8_lossy(texto)))
    }

    pub fn estado(&self) -> Result<String, Error> {
        self.llamar(operacion::ESTADO, "", &[])
    }

    pub fn orden(&self, linea: &str) -> Result<String, Error> {
        self.llamar(operacion::ORDEN, linea, &[])
    }

    /// Otra conexión, para dársela a otro programa.
    pub fn conectar_canal(&self) -> Result<Canal, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(operacion::CONECTAR, "", &[Adjunto::igual(&suyo)])?;
        Ok(nuestro)
    }

    /// Una conexión con el protocolo de una familia (`plataforma::Cliente`).
    pub fn conectar_familia(&self, familia: &str) -> Result<Canal, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(operacion::CONECTAR_FAMILIA, familia, &[Adjunto::igual(&suyo)])?;
        Ok(nuestro)
    }
}
