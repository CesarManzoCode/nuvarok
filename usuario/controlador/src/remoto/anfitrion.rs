//! Un servicio del anfitrión entre procesos.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Canal;

use super::{
    Enlace, Escritor, Lector, Llegada, PLAZO_CORTO_MS, PRESENTAR, PRIMERA_ORDEN, Prestado, Salida, Servidor, ceros,
    orden_desconocida,
};
use crate::avisos::Avisos;
use crate::buses::anfitrion::{CanalAnfitrion, MAX_CARGA};
use crate::fallo::{Causa, Fallo};

const PEDIR: u32 = PRIMERA_ORDEN;
const VIGILAR: u32 = PRIMERA_ORDEN + 1;
const RECOGER: u32 = PRIMERA_ORDEN + 2;
const PLAZO_LARGO_MS: u32 = 10_000;

/// El servicio, del lado de quien lo usa.
pub struct Cliente {
    enlace: Enlace,
    tipo: String,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Result<Cliente, Fallo> {
        let enlace = Enlace::nuevo(canal);
        let tipo = enlace.pedir(PRESENTAR, &Escritor::nuevo(), PLAZO_CORTO_MS)?.lector().texto()?;
        Ok(Cliente { enlace, tipo })
    }

    /// Una operación cuya respuesta puede no caber en un mensaje.
    fn hacer(&self, orden: u32, parametros: &mut Escritor, carga: &[u8]) -> Result<Vec<u8>, Fallo> {
        if carga.len() > MAX_CARGA {
            return Err(Fallo::nuevo(Causa::Argumento, "demasiado para un servicio del anfitrión"));
        }
        // La zona se toma siempre: la respuesta puede ser grande.
        let turno = self.enlace.zona(MAX_CARGA)?;
        parametros.u32(carga.len() as u32);
        if carga.len() <= super::EN_LINEA {
            parametros.crudo(carga);
        } else if let Some(z) = (*turno).as_ref() {
            z.copiar_a(0, carga)?;
        }
        let r = self.enlace.pedir(orden, parametros, PLAZO_LARGO_MS)?;
        let mut l = r.lector();
        let hay = l.logico()?;
        let largo = l.u32()? as usize;
        if !hay {
            return Ok(Vec::new());
        }
        if largo > MAX_CARGA {
            return Err(Fallo::protocolo("un servicio del anfitrión contestó de más"));
        }
        if largo <= super::EN_LINEA {
            return Ok(l.crudo(largo)?.to_vec());
        }
        let mut datos = ceros(largo)?;
        if let Some(z) = (*turno).as_ref() {
            z.copiar_de(0, &mut datos)?;
        }
        Ok(datos)
    }
}

impl CanalAnfitrion for Cliente {
    fn tipo(&self) -> String {
        self.tipo.clone()
    }

    fn pedir(&mut self, operacion: u32, carga: &[u8]) -> Result<Vec<u8>, Fallo> {
        let mut p = Escritor::nuevo();
        p.u32(operacion);
        self.hacer(PEDIR, &mut p, carga)
    }

    fn vigilar(&mut self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        self.enlace.con_aviso(VIGILAR, &mut Escritor::nuevo(), avisos, aviso)
    }

    fn recoger(&mut self) -> Result<Option<Vec<u8>>, Fallo> {
        let r = self.hacer(RECOGER, &mut Escritor::nuevo(), &[])?;
        Ok((!r.is_empty()).then_some(r))
    }
}

/// Atiende al que usa un servicio local.
pub struct Atendido {
    canal: Prestado<Box<dyn CanalAnfitrion>>,
}

impl Atendido {
    pub fn nuevo(canal: Prestado<Box<dyn CanalAnfitrion>>) -> Atendido {
        Atendido { canal }
    }
}

impl Drop for Atendido {
    fn drop(&mut self) {
        self.canal.tomar().soltar();
    }
}

fn contestar(llega: &Llegada<'_>, datos: Option<Vec<u8>>) -> Result<Salida, Fallo> {
    let mut e = Escritor::nuevo();
    let largo = datos.as_ref().map_or(0, Vec::len);
    if largo > MAX_CARGA {
        return Err(Fallo::protocolo("el anfitrión mandó más de lo que cabe"));
    }
    e.logico(datos.is_some()).u32(largo as u32);
    if let Some(d) = datos {
        if d.len() <= super::EN_LINEA {
            e.crudo(&d);
        } else {
            llega.zona()?.copiar_a(0, &d)?;
        }
    }
    Ok(e.into())
}

impl Servidor for Atendido {
    fn atender(&mut self, orden: u32, p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Salida, Fallo> {
        let mut c = self.canal.tomar();
        match orden {
            PRESENTAR => {
                let mut e = Escritor::nuevo();
                e.texto(&c.tipo());
                Ok(e.into())
            }
            PEDIR => {
                let operacion = p.u32()?;
                let carga = llega.datos(p)?;
                let r = c.pedir(operacion, &carga)?;
                contestar(llega, Some(r))
            }
            VIGILAR => {
                let avisos = llega.aviso(p)?;
                c.vigilar(&avisos, 0)?;
                Ok(Salida::nada())
            }
            RECOGER => {
                let suceso = c.recoger()?;
                contestar(llega, suceso)
            }
            otra => Err(orden_desconocida(otra)),
        }
    }
}
