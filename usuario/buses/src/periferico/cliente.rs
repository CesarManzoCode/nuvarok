//! Cómo un programa usa los periféricos: los lista, abre uno y lo usa por el
//! trait de su clase. Cada función la tiene un programa a la vez.
//!
//! ```ignore
//! let p = buses::periferico::Cliente::nuevo(canal_de_buses);
//! for e in p.listar()? { /* serie0, tarjetas0, fido0… */ }
//! let puerto = p.serie("serie0")?;
//! puerto.fijar_modo(ModoSerial { baudios: 115200, ..Default::default() })?;
//! puerto.escribir(b"AT\r", 1000)?;
//! ```

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::periferico::Clase;
use controlador::remoto::Enlace;
use controlador::{Con, Fallo};
use nv::Canal;
use nv::canal::Adjunto;

use super::remoto::{FidoRemoto, NfcRemoto, ParaleloRemoto, SerieRemota, SueltoRemoto, TarjetasRemotas};
use crate::protocolo::operacion;

/// Una función que hay ahora.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entrada {
    /// `serie0`, `tarjetas1`…: el mismo para el mismo lugar mientras dure el servicio.
    pub nombre: String,
    pub clase: Clase,
    pub ocupada: bool,
    /// El usuario la negó (`periferico negar`).
    pub negada: bool,
    /// El aparato en el administrador.
    pub aparato: String,
    pub descripcion: String,
}

/// Una línea de la lista: campos separados por tabuladores.
pub(super) fn leer_entrada(linea: &str) -> Option<Entrada> {
    let mut c = linea.split('\t');
    Some(Entrada {
        nombre: String::from(c.next()?),
        clase: Clase::de_nombre(c.next()?)?,
        ocupada: c.next()? == "1",
        negada: c.next()? == "1",
        aparato: String::from(c.next()?),
        descripcion: String::from(c.next()?),
    })
}

pub struct Cliente {
    buses: crate::Cliente,
}

impl Cliente {
    /// `canal`: una conexión con el servicio `buses`.
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { buses: crate::Cliente::nuevo(canal) }
    }

    pub fn listar(&self) -> Result<Vec<Entrada>, Fallo> {
        let texto = self.buses.pedir(operacion::PERIFERICOS, "", &[])?;
        Ok(texto.lines().filter_map(leer_entrada).collect())
    }

    /// Cancela lo que está haciendo la llave FIDO `nombre`.
    pub fn cancelar(&self, nombre: &str) -> Result<(), Fallo> {
        self.buses.pedir(operacion::CANCELAR, nombre, &[]).map(drop)
    }

    fn enlace(&self, nombre: &str) -> Result<Enlace, Fallo> {
        let (nuestro, suyo) = Canal::crear().con("CanalCrear")?;
        self.buses.pedir(operacion::ABRIR, nombre, &[Adjunto::igual(&suyo)])?;
        Ok(Enlace::nuevo(nuestro))
    }

    /// Lo abre con DTR y RTS arriba y el modo que tenía (9600 8N1 la primera vez).
    pub fn serie(&self, nombre: &str) -> Result<SerieRemota, Fallo> {
        self.enlace(nombre).map(SerieRemota::nuevo)
    }

    pub fn paralelo(&self, nombre: &str) -> Result<ParaleloRemoto, Fallo> {
        self.enlace(nombre).map(ParaleloRemoto::nuevo)
    }

    /// Sirve para `tarjetas` (ISO 7816-4, PIV, OpenPGP).
    pub fn tarjetas(&self, nombre: &str) -> Result<TarjetasRemotas, Fallo> {
        self.enlace(nombre).map(TarjetasRemotas::nuevo)
    }

    /// Sirve para `nfc` (etiquetas y NDEF).
    pub fn nfc(&self, nombre: &str) -> Result<NfcRemoto, Fallo> {
        self.enlace(nombre).map(NfcRemoto::nuevo)
    }

    /// Sirve para `fido2` (CTAP 1 y 2).
    pub fn fido(&self, nombre: &str) -> Result<FidoRemoto, Fallo> {
        let enlace = self.enlace(nombre)?;
        let aparte = crate::Cliente::nuevo(self.buses.conectar_canal().con("buses: CONECTAR")?);
        Ok(FidoRemoto::nuevo(enlace, String::from(nombre), aparte))
    }

    pub fn suelto(&self, nombre: &str) -> Result<SueltoRemoto, Fallo> {
        self.enlace(nombre).map(SueltoRemoto::nuevo)
    }

    /// Un canal por el que llega un mensaje de texto cada vez que aparece
    /// (`+ nombre clase`) o se va (`- nombre clase`) una función.
    pub fn cambios(&self) -> Result<Canal, Fallo> {
        let (nuestro, suyo) = Canal::crear().con("CanalCrear")?;
        self.buses.pedir(operacion::SUSCRIBIR, "", &[Adjunto::igual(&suyo)])?;
        Ok(nuestro)
    }

    /// Una conexión para otro programa que solo puede listar y abrir las clases
    /// de `clases`: ni órdenes, ni permisos, ni el resto de `buses`.
    pub fn limitada(&self, clases: &[Clase]) -> Result<Canal, Fallo> {
        let nombres: Vec<&str> = clases.iter().map(|c| c.nombre()).collect();
        let (nuestro, suyo) = Canal::crear().con("CanalCrear")?;
        self.buses.pedir(operacion::CONECTAR, &nombres.join(" "), &[Adjunto::igual(&suyo)])?;
        Ok(nuestro)
    }
}
