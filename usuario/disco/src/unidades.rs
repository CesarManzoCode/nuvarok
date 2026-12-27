//! Las ópticas, las cintas y los cambiadores, del lado del cliente: las
//! bibliotecas `optica` y `cinta` sobre las órdenes crudas del servicio.

use alloc::format;
use core::cell::RefCell;

use biblioteca as nv;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use nv::{Error, Memoria};
use scsi::{Ejecutor, Resultado, Traslado, estado};

use crate::{Cliente, Cruda, MAX_BYTES_CRUDA, MAX_BYTES_DATOS, RespuestaCruda, Sentido};

/// Una unidad SCSI del servicio. Hace falta una conexión que escriba.
pub struct Unidad<'a> {
    cliente: &'a Cliente,
    disco: u32,
    /// Para los datos que no caben en un mensaje, y cuánto mide.
    memoria: RefCell<Option<(Memoria, usize)>>,
}

impl Cliente {
    pub fn unidad(&self, disco: u32) -> Unidad<'_> {
        Unidad { cliente: self, disco, memoria: RefCell::new(None) }
    }

    pub fn optica(&self, disco: u32) -> optica::Optica<Unidad<'_>> {
        optica::Optica::nueva(self.unidad(disco))
    }

    pub fn cinta(&self, disco: u32) -> cinta::Cinta<Unidad<'_>> {
        cinta::Cinta::nueva(self.unidad(disco))
    }

    pub fn cambiador(&self, disco: u32) -> Result<cinta::Cambiador<Unidad<'_>>, FalloOrden> {
        cinta::Cambiador::nuevo(self.unidad(disco))
    }
}

fn fallo(e: Error, disco: u32) -> FalloOrden {
    let clase = match e {
        Error::NoSoportado => ClaseFallo::NoSoportado,
        Error::ArgumentoInvalido => ClaseFallo::Argumento,
        Error::FueraDeRango => ClaseFallo::FueraDeRango,
        Error::SinDerechos => ClaseFallo::SoloLectura,
        Error::NoEncontrado => ClaseFallo::Ausente,
        Error::Ocupado => ClaseFallo::Reservada,
        Error::Cancelado => ClaseFallo::Cancelada,
        _ => ClaseFallo::Aparato,
    };
    FalloOrden::nuevo(clase, format!("el servicio de discos, unidad {}: {} ({:?})", disco, e.nombre(), e))
}

impl Unidad<'_> {
    fn mandar(&self, orden: &Cruda, datos: &mut Traslado<'_>, plazo_ms: u32) -> Result<RespuestaCruda, Error> {
        let largo = match datos {
            Traslado::Ninguno => 0,
            Traslado::Leer(b) => b.len(),
            Traslado::Escribir(b) => b.len(),
        };
        if largo <= MAX_BYTES_DATOS {
            let ceros;
            let van: &[u8] = match datos {
                Traslado::Escribir(b) => b,
                _ => {
                    ceros = alloc::vec![0u8; largo];
                    &ceros
                }
            };
            let (r, vuelta, _) = self.cliente.cruda(self.disco, orden, van, plazo_ms)?;
            if let Traslado::Leer(b) = datos {
                let n = b.len().min(vuelta.len());
                b[..n].copy_from_slice(&vuelta[..n]);
            }
            return Ok(r);
        }
        if largo > MAX_BYTES_CRUDA as usize {
            return Err(Error::ArgumentoInvalido);
        }
        let mut guardada = self.memoria.borrow_mut();
        if guardada.as_ref().is_none_or(|(_, n)| *n < largo) {
            *guardada = Some((Memoria::crear(largo.next_multiple_of(4096) as u64)?, largo));
        }
        let Some((memoria, _)) = guardada.as_ref() else { return Err(Error::Interno) };
        if let Traslado::Escribir(b) = datos {
            memoria.escribir(0, b)?;
        }
        let (r, _) = self.cliente.cruda_memoria(self.disco, orden, memoria, largo as u32, plazo_ms)?;
        if let Traslado::Leer(b) = datos {
            memoria.leer(0, b)?;
        }
        Ok(r)
    }
}

impl Ejecutor for Unidad<'_> {
    fn ejecutar(&mut self, cdb: &[u8], mut datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        let sentido = match &datos {
            Traslado::Ninguno => Sentido::Ninguno,
            Traslado::Leer(_) => Sentido::DelAparato,
            Traslado::Escribir(_) => Sentido::AlAparato,
        };
        let orden = Cruda::Scsi { cdb: cdb.to_vec(), sentido };
        match self.mandar(&orden, &mut datos, plazo_ms).map_err(|e| fallo(e, self.disco))? {
            RespuestaCruda::Scsi { estado, sentido, resto } => Ok(Resultado { estado, sentido, resto }),
            _ => Ok(Resultado { estado: estado::BIEN, ..Resultado::default() }),
        }
    }
}
