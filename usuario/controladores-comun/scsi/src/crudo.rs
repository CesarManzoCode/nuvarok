//! Un `Ejecutor` sobre órdenes crudas: para quien no tiene el aparato sino al
//! que lo tiene (el servicio de discos, por `Que::Cruda`).

use controlador::familias::almacenamiento::{Cruda, Datos, FalloOrden, Que, Respuesta, RespuestaCruda, Sentido};

use crate::{Ejecutor, Resultado, Traslado, estado};

/// Hace una orden: recibe qué y sus datos, y devuelve la respuesta y los datos.
pub type Mandar<'a> = dyn FnMut(Que, Datos, u32) -> (Result<Respuesta, FalloOrden>, Datos) + 'a;

pub struct PorCrudas<'a> {
    pub mandar: &'a mut Mandar<'a>,
}

impl Ejecutor for PorCrudas<'_> {
    fn ejecutar(&mut self, cdb: &[u8], mut datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        let (sentido, envio) = match &datos {
            Traslado::Ninguno => (Sentido::Ninguno, Datos::Ninguno),
            Traslado::Leer(b) => (Sentido::DelAparato, Datos::Bytes(alloc::vec![0; b.len()])),
            Traslado::Escribir(b) => (Sentido::AlAparato, Datos::Bytes(b.to_vec())),
        };
        let que = Que::Cruda(Cruda::Scsi { cdb: cdb.to_vec(), sentido });
        let (fin, vuelta) = (self.mandar)(que, envio, plazo_ms);
        if let (Traslado::Leer(b), Datos::Bytes(leido)) = (&mut datos, &vuelta) {
            let n = b.len().min(leido.len());
            b[..n].copy_from_slice(&leido[..n]);
        }
        let cruda = match fin {
            Ok(Respuesta::Cruda { respuesta, .. }) => Some(respuesta),
            Ok(_) => None,
            // Con respuesta del aparato, el fallo es suyo y lo interpreta quien pidió.
            Err(f) => match f.respuesta {
                Some(r @ RespuestaCruda::Scsi { .. }) => Some(r),
                _ => return Err(f),
            },
        };
        match cruda {
            Some(RespuestaCruda::Scsi { estado, sentido, resto }) => Ok(Resultado { estado, sentido, resto }),
            _ => Ok(Resultado { estado: estado::BIEN, sentido: alloc::vec::Vec::new(), resto: 0 }),
        }
    }
}
