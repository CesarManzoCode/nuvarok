//! Lo que un controlador pide conservar de su aparato entre arranques (el
//! emparejamiento con un teléfono): un archivo por aparato que solo lee el
//! sistema, reemplazado entero. Las claves quedan protegidas por el cifrado del
//! disco cuando el disco está cifrado. Su contenido no se muestra ni se anota.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use biblioteca as nv;
use comun::archivos::ErrorArchivos;
use nv::canal::ManijaRecibida;
use nv::{Error, eprintln};

use crate::servicio::{Fallo, Medio, Resultado, Salida, Servicio, canal_recibido};

const CARPETA: &str = "/sistema/red-emparejados";
/// Lo más que ocupa lo de un aparato.
const MAXIMO: usize = 4096;

/// El nombre del aparato viene de él: solo sirve como nombre de archivo si no
/// puede salirse de la carpeta.
fn ruta(nombre: &str) -> Option<String> {
    let valido = (1..=64).contains(&nombre.len()) && nombre.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-');
    valido.then(|| format!("{CARPETA}/{nombre}"))
}

impl Servicio {
    /// La conexión con `archivos` para lo que se recuerda. Solo la da quien
    /// arrancó el servicio o quien él conectó: quien la diera recibiría los
    /// secretos.
    pub(crate) fn op_almacen(&mut self, clave: u64, manijas: Vec<ManijaRecibida>) -> Resultado {
        if !self.es_principal(clave) {
            return Err(Fallo::Sistema(Error::SinDerechos));
        }
        let archivos = Archivos::nuevo(canal_recibido(manijas)?);
        if let Err(e) = archivos.crear_directorio(CARPETA, 0o700)
            && e.archivos() != Some(ErrorArchivos::YaExiste)
        {
            self.anotar(format!("sin dónde recordar los emparejamientos: crear {CARPETA}: {e}"));
            return Err(Fallo::Sistema(Error::NoSoportado));
        }
        self.almacen = Some(archivos);
        for idx in 0..self.interfaces.len() {
            self.dar_recuerdo(idx);
            self.guardar_recuerdo(idx);
        }
        Ok(Some(Salida::default()))
    }

    /// Le da al controlador lo que se guardó de su aparato, o que no hay nada.
    pub(crate) fn dar_recuerdo(&mut self, idx: usize) {
        let Some(archivos) = &self.almacen else { return };
        let Some(Medio::Integrada(r)) = self.interfaces.get_mut(idx).map(|i| &mut i.medio) else { return };
        let Some(ruta) = r.recuerdo().and_then(|n| ruta(&n)) else { return };
        let fallo = match archivos.leer_todo(&ruta) {
            Ok(d) => {
                r.recordar(Some(&d).filter(|d| d.len() <= MAXIMO).map(Vec::as_slice));
                None
            }
            Err(e) if e.archivos() == Some(ErrorArchivos::NoExiste) => {
                r.recordar(None);
                None
            }
            Err(e) => Some(format!("no se pudo leer lo recordado del aparato: {e}")),
        };
        if let Some(t) = fallo {
            eprintln!("red: {}", t);
            self.interfaces[idx].anotar(t);
        }
    }

    /// Escribe o borra lo que el controlador tenga pendiente. Sin almacén queda
    /// pendiente en él.
    pub(crate) fn guardar_recuerdo(&mut self, idx: usize) {
        let Some(archivos) = &self.almacen else { return };
        let Some(Medio::Integrada(r)) = self.interfaces.get_mut(idx).map(|i| &mut i.medio) else { return };
        let Some(ruta) = r.recuerdo().and_then(|n| ruta(&n)) else { return };
        let hecho = match r.por_recordar() {
            None => return,
            Some(Some(datos)) => {
                let nueva = format!("{ruta}.nuevo");
                archivos.escribir_archivo(&nueva, &datos, 0o600).and_then(|()| archivos.renombrar(&nueva, &ruta))
            }
            Some(None) => match archivos.borrar(&ruta) {
                Err(e) if e.archivos() != Some(ErrorArchivos::NoExiste) => Err(e),
                _ => Ok(()),
            },
        };
        if let Err(e) = hecho {
            let t = format!("no se pudo actualizar lo recordado del aparato: {e}");
            eprintln!("red: {}", t);
            self.interfaces[idx].anotar(t);
        }
    }

    /// Olvida lo de todos los aparatos. Lo piden quien arrancó el servicio o una
    /// conexión dada con el super sudo.
    pub(crate) fn op_olvidar_emparejados(&mut self, clave: u64) -> Resultado {
        if !self.es_principal(clave) && self.marca_de(clave) == 0 {
            return Err(Fallo::Sistema(Error::SinDerechos));
        }
        if let Some(archivos) = &self.almacen {
            let entradas = match archivos.directorio(CARPETA) {
                Ok(e) => e,
                Err(e) => {
                    self.anotar(format!("no se pudo mirar {CARPETA}: {e}"));
                    return Err(Fallo::Sistema(Error::NoSoportado));
                }
            };
            let mut quedan = false;
            for e in entradas {
                let nombre = e.nombre_texto();
                if nombre == "." || nombre == ".." {
                    continue;
                }
                if let Err(f) = archivos.borrar(&format!("{CARPETA}/{nombre}")) {
                    eprintln!("red: no se pudo olvidar un aparato emparejado: {}", f);
                    quedan = true;
                }
            }
            if quedan {
                return Err(Fallo::Sistema(Error::NoSoportado));
            }
        }
        for i in &mut self.interfaces {
            if let Medio::Integrada(r) = &mut i.medio {
                r.olvidar();
            }
        }
        Ok(Some(Salida::default()))
    }
}
