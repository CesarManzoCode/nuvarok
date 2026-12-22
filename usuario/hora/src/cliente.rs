//! Cliente del servicio `hora`.

use alloc::vec::Vec;

use biblioteca as nv;
use nv::canal::Adjunto;
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error};

use crate::protocolo::{Escritor, Estado, InfoServidor, Lector, Politica, orden};

#[derive(Debug)]
pub struct Cliente {
    canal: Canal,
    /// Cuánto se espera cada respuesta.
    pub espera: Duracion,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, espera: Duracion::desde_s(5) }
    }

    fn llamar(&self, orden: u32, valor: u32, cuerpo: &[u8], adjunta: Option<&Canal>) -> Result<(u32, Vec<u8>), Error> {
        let mut s = Escritor::default();
        s.u32(orden);
        s.u32(valor);
        s.bytes.extend_from_slice(cuerpo);
        let plazo = plazo_en(self.espera);
        let mensaje = match adjunta {
            Some(c) => self.canal.llamar_con_manijas(&s.bytes, &[Adjunto::igual(c)], plazo)?,
            None => self.canal.llamar(&s.bytes, plazo)?,
        };
        let mut l = Lector(&mensaje.datos);
        let estado = l.u32().ok_or(Error::FormatoInvalido)? as i32;
        let cantidad = l.u32().ok_or(Error::FormatoInvalido)?;
        nv::interfaz::resultado(i64::from(estado))?;
        Ok((cantidad, l.0.to_vec()))
    }

    pub fn estado(&self) -> Result<Estado, Error> {
        let (_, cuerpo) = self.llamar(orden::ESTADO, 0, &[], None)?;
        Estado::leer(&mut Lector(&cuerpo)).ok_or(Error::FormatoInvalido)
    }

    pub fn servidores(&self) -> Result<Vec<InfoServidor>, Error> {
        let (cantidad, cuerpo) = self.llamar(orden::SERVIDORES, 0, &[], None)?;
        let mut l = Lector(&cuerpo);
        (0..cantidad).map(|_| InfoServidor::leer(&mut l).ok_or(Error::FormatoInvalido)).collect()
    }

    /// Agrega un servidor por nombre o dirección; de un nombre se usan hasta
    /// `direcciones` (1 a 4) de sus direcciones.
    pub fn agregar(&self, nombre: &str, puerto: u16, direcciones: u16) -> Result<(), Error> {
        let valor = u32::from(puerto) | u32::from(direcciones) << 16;
        self.llamar(orden::AGREGAR, valor, nombre.as_bytes(), None)?;
        Ok(())
    }

    pub fn quitar(&self, nombre: &str, puerto: u16) -> Result<(), Error> {
        self.llamar(orden::QUITAR, u32::from(puerto), nombre.as_bytes(), None)?;
        Ok(())
    }

    /// Consulta ya a todos. No espera las respuestas: `Estado::actualizaciones`
    /// cuenta cuándo llegó una medición nueva.
    pub fn sincronizar(&self) -> Result<u32, Error> {
        Ok(self.llamar(orden::SINCRONIZAR, 0, &[], None)?.0)
    }

    pub fn politica(&self) -> Result<Politica, Error> {
        let (_, cuerpo) = self.llamar(orden::POLITICA, 0, &[], None)?;
        Politica::leer(&mut Lector(&cuerpo)).ok_or(Error::FormatoInvalido)
    }

    pub fn fijar_politica(&self, politica: &Politica) -> Result<(), Error> {
        let mut s = Escritor::default();
        politica.escribir(&mut s);
        self.llamar(orden::FIJAR_POLITICA, 0, &s.bytes, None)?;
        Ok(())
    }

    /// Otra conexión con el servicio, para dársela a otro programa.
    pub fn conectar_canal(&self) -> Result<Canal, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(orden::CONECTAR, 0, &[], Some(&suyo))?;
        Ok(nuestro)
    }
}
