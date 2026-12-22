//! El lado del cliente: una petición es la operación (`u32`) y su cuerpo; la
//! respuesta, el estado (`i32`: 0 o `-(Error)`) y su cuerpo, o el texto
//! completo del fallo (D-035).

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use biblioteca as nv;
use nv::canal::{Adjunto, ManijaRecibida};
use nv::interfaz::TipoObjeto;
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error, Manija, llamada};

use crate::codec::{Escritor, Lector};

/// Operación que atiende `servidor` por su cuenta en todos los servicios:
/// abre otra conexión, con la identidad de esta, por el canal adjunto.
pub const CONECTAR: u32 = 0xffff_0001;
/// Bytes que caben en una respuesta.
pub const MAX_RESPUESTA: usize = 60 * 1024;

/// Por qué falló una operación: el error y todo lo que dijo el servicio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fallo {
    pub error: Error,
    pub texto: String,
}

impl Fallo {
    pub fn nuevo(error: Error, texto: impl Into<String>) -> Fallo {
        Fallo { error, texto: texto.into() }
    }
}

impl From<Error> for Fallo {
    fn from(error: Error) -> Fallo {
        Fallo { error, texto: String::new() }
    }
}

impl fmt::Display for Fallo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.texto.is_empty() {
            f.write_str(self.error.nombre())
        } else {
            f.write_str(&self.texto)
        }
    }
}

pub type R<T> = Result<T, Fallo>;

/// Deja en cero un búfer que llevó una clave, también su parte sin usar, y lo
/// vacía.
pub fn borrar(datos: &mut Vec<u8>) {
    datos.clear();
    for b in datos.spare_capacity_mut() {
        // SEGURIDAD: `b` es una posición reservada del búfer, válida para
        // escribir; volátil para que el compilador no la quite.
        unsafe { core::ptr::write_volatile(b, core::mem::MaybeUninit::new(0)) };
    }
}

/// Lo que devuelve un servicio.
#[derive(Debug, Default)]
pub struct Vuelta {
    pub cuerpo: Vec<u8>,
    pub manijas: Vec<ManijaRecibida>,
}

impl Vuelta {
    pub fn lector(&self) -> Lector<'_> {
        Lector(&self.cuerpo)
    }

    /// La primera manija, si es un canal.
    pub fn canal(self) -> R<Canal> {
        match self.manijas.into_iter().next() {
            Some(m) if m.tipo == Some(TipoObjeto::Canal) => Ok(Canal::desde_manija(m.manija)),
            _ => Err(Fallo::nuevo(Error::FormatoInvalido, "la respuesta no trae el canal prometido")),
        }
    }
}

/// Una conexión con un servicio.
#[derive(Debug)]
pub struct Conexion {
    canal: Canal,
    pub espera: Duracion,
}

impl Conexion {
    pub fn nueva(canal: Canal) -> Conexion {
        Conexion { canal, espera: Duracion::desde_s(60) }
    }

    pub fn canal(&self) -> &Canal {
        &self.canal
    }

    pub fn en_canal(self) -> Canal {
        self.canal
    }

    pub fn pedir(&self, operacion: u32, cuerpo: &Escritor, adjuntas: &[&Manija]) -> R<Vuelta> {
        let mut bytes = Vec::with_capacity(4 + cuerpo.0.len());
        bytes.extend_from_slice(&operacion.to_le_bytes());
        bytes.extend_from_slice(&cuerpo.0);
        let adjuntos: Vec<Adjunto<'_>> = adjuntas.iter().map(|m| Adjunto::igual(m)).collect();
        let mut mensaje =
            self.canal.llamar_con_capacidad(&bytes, &adjuntos, MAX_RESPUESTA, 16, plazo_en(self.espera))?;
        let estado = Lector(&mensaje.datos).i32()?;
        mensaje.datos.drain(..4);
        if estado == 0 {
            return Ok(Vuelta { cuerpo: mensaje.datos, manijas: mensaje.manijas });
        }
        Err(Fallo {
            error: Error::desde_codigo(i64::from(estado)).unwrap_or(Error::FormatoInvalido),
            texto: String::from_utf8_lossy(&mensaje.datos).into_owned(),
        })
    }

    /// Como `pedir`, sin manijas ni respuesta, para cuerpos con claves: las
    /// copias que se hacen para enviarlos quedan en cero.
    pub fn pedir_secreto(&self, operacion: u32, mut cuerpo: Escritor) -> R<()> {
        // Los primeros 4 bytes son el identificador de transacción del núcleo.
        let mut envio = Vec::with_capacity(8 + cuerpo.0.len());
        envio.extend_from_slice(&[0; 4]);
        envio.extend_from_slice(&operacion.to_le_bytes());
        envio.extend_from_slice(&cuerpo.0);
        borrar(&mut cuerpo.0);
        let mut recibo = alloc::vec![0u8; MAX_RESPUESTA + 4];
        let r = llamada::canal_llamar(self.canal.en_bruto(), &envio, &[], &mut recibo, &mut [], plazo_en(self.espera));
        borrar(&mut envio);
        let (n, _) = r.map_err(|e| Fallo::from(e.error))?;
        let datos = recibo.get(4..n).ok_or(Error::FormatoInvalido)?;
        let estado = Lector(datos).i32()?;
        if estado == 0 {
            return Ok(());
        }
        Err(Fallo {
            error: Error::desde_codigo(i64::from(estado)).unwrap_or(Error::FormatoInvalido),
            texto: String::from_utf8_lossy(&datos[4..]).into_owned(),
        })
    }

    /// Sin cuerpo ni manijas.
    pub fn orden(&self, operacion: u32) -> R<Vuelta> {
        self.pedir(operacion, &Escritor::default(), &[])
    }

    /// Otra conexión con el mismo servicio y la identidad de esta.
    pub fn conectar_canal(&self) -> R<Canal> {
        let (nuestro, suyo) = Canal::crear()?;
        self.pedir(CONECTAR, &Escritor::default(), &[&suyo])?;
        Ok(nuestro)
    }
}
