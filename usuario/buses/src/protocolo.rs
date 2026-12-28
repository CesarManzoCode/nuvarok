//! Cómo se le pregunta al servicio: mensajes con una operación (`u32`) y un texto;
//! contesta un estado (`i32`: 0 o `-(Error)`) y un texto.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::{Con, Fallo};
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
    /// Otra conexión: el canal va adjunto. Con clases de periférico en el texto
    /// (`serie fido`), la nueva queda limitada a ellas; con `=N`, lleva la
    /// marca N y se le puede quitar (`REVOCAR`). Las que salen de ella heredan
    /// las dos cosas.
    pub const CONECTAR: u32 = 3;
    /// Una conexión con el protocolo propio de una familia: su nombre y el canal
    /// adjunto. Tras el nombre pueden ir `limitada` (sin lo que la familia
    /// reserva) y `=N`.
    pub const CONECTAR_FAMILIA: u32 = 4;
    /// Los periféricos que hay, uno por línea (`periferico::Entrada`).
    pub const PERIFERICOS: u32 = 5;
    /// Abrir el periférico que dice el texto; el canal va adjunto.
    pub const ABRIR: u32 = 6;
    /// Avisar por el canal adjunto cada periférico que aparece o se va.
    pub const SUSCRIBIR: u32 = 7;
    /// Cancelar lo que hace la llave FIDO que dice el texto. Va por otra conexión
    /// que la del intercambio, y la pueden pedir las limitadas a `fido`.
    pub const CANCELAR: u32 = 8;
    /// Dónde guarda lo suyo una familia: su nombre y un canal con `archivos`
    /// adjunto.
    pub const ALMACEN: u32 = 9;
    /// Una conexión con `plataforma` que puede manejar las huellas, con el canal
    /// adjunto. Solo se atiende por la primera conexión con el servicio: es para
    /// `usuarios`.
    pub const CONECTAR_HUELLA: u32 = 10;
    /// Cierra las conexiones con la marca que dice el texto, también las de las
    /// familias. No la puede pedir una conexión limitada ni marcada.
    pub const REVOCAR: u32 = 11;
}

/// Saca de las palabras de `texto` la marca (`=N`): lo demás y ella.
pub(crate) fn sin_marca(texto: &str) -> Result<(String, Option<u32>), Error> {
    let (mut resto, mut marca) = (String::new(), None);
    for p in texto.split_whitespace() {
        match p.strip_prefix('=') {
            Some(n) => marca = Some(n.parse().map_err(|_| Error::ArgumentoInvalido)?),
            None => {
                resto.push_str(p);
                resto.push(' ');
            }
        }
    }
    Ok((resto, marca))
}

/// Bytes de texto de una respuesta como mucho.
pub const MAX_TEXTO: usize = 32 * 1024;

/// Una petición escrita sin esperar respuesta, para quien guarda la primera
/// conexión y no puede quedarse esperando (`sistema`): sin número de
/// transacción, la operación y su texto.
pub fn sin_esperar(operacion: u32, texto: &str) -> Vec<u8> {
    let mut b = 0u32.to_le_bytes().to_vec();
    b.extend_from_slice(&operacion.to_le_bytes());
    b.extend_from_slice(texto.as_bytes());
    b
}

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

    /// Como `llamar`, con el texto del error del servicio.
    pub(crate) fn pedir(&self, operacion: u32, texto: &str, adjunto: &[Adjunto<'_>]) -> Result<String, Fallo> {
        let mut b = operacion.to_le_bytes().to_vec();
        b.extend_from_slice(texto.as_bytes());
        let m = self.canal.llamar_con_manijas(&b, adjunto, plazo_en(PLAZO)).con("llamar a buses")?;
        let (estado, texto) = m.datos.split_first_chunk::<4>().ok_or_else(|| Fallo::protocolo("buses contestó menos de 4 bytes"))?;
        let texto = String::from(String::from_utf8_lossy(texto));
        match nv::interfaz::resultado(i64::from(i32::from_le_bytes(*estado))) {
            Ok(_) => Ok(texto),
            Err(e) => Err(Fallo::sistema(&texto, e)),
        }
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
