//! Los archivos que el servidor de Wayland les da a sus clientes sin ser un
//! proceso: el extremo de escritura de una tubería hacia él (portapapeles) y
//! un contenido fijo que se puede mapear (el teclado XKB).

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca::Memoria;
use biblioteca::sinc::Mutex;

use crate::archivo::{Archivo, Estado, Mapeable, modo};
use crate::errno::{Errno, Res};
use crate::hilo::{Hilo, Timbre};
use crate::usuario::{Destino, Origen};

/// Lo más que se recibe de una vez por una selección.
const MAXIMO_RECIBIDO: usize = 4 << 20;

/// Lo que llega por la tubería; `cerrado` cuando ya nadie puede escribir.
pub struct Recibido {
    pub datos: Mutex<Vec<u8>>,
    pub cerrado: AtomicBool,
    timbre: Arc<Timbre>,
}

impl Recibido {
    pub fn nuevo(timbre: Arc<Timbre>) -> Arc<Recibido> {
        Arc::new(Recibido { datos: Mutex::new(Vec::new()), cerrado: AtomicBool::new(false), timbre })
    }
}

/// El extremo que se le da al cliente. Al soltarse la última referencia se
/// cerró.
pub struct Escritura(pub Arc<Recibido>);

impl Drop for Escritura {
    fn drop(&mut self) {
        self.0.cerrado.store(true, Ordering::SeqCst);
        self.0.timbre.tocar();
    }
}

fn estado_de(tipo: u32, tamano: u64) -> Estado {
    Estado { modo: tipo | 0o600, enlaces: 1, tamano, tamano_bloque: 4096, ..Estado::default() }
}

impl Archivo for Escritura {
    fn escribir(&self, _h: &Hilo, _posicion: u64, o: &mut Origen<'_>, _espera: bool) -> Res<usize> {
        let mut datos = self.0.datos.tomar();
        let libre = MAXIMO_RECIBIDO.saturating_sub(datos.len());
        if libre == 0 && o.restante() != 0 {
            return Err(Errno::EPIPE);
        }
        let n = o.restante().min(libre);
        let antes = datos.len();
        datos.try_reserve(n).map_err(|_| Errno::ENOMEM)?;
        datos.resize(antes + n, 0);
        let sacados = o.sacar(&mut datos[antes..]);
        datos.truncate(antes + sacados.unwrap_or(0));
        sacados
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(estado_de(modo::TUBERIA, 0))
    }

    fn nombre(&self) -> String {
        String::from("pipe:[wayland]")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

/// Un contenido que no cambia.
pub struct Fijo {
    memoria: Arc<Memoria>,
    tamano: u64,
}

impl Fijo {
    pub fn nuevo(datos: &[u8]) -> Res<Fijo> {
        let memoria = Memoria::crear(datos.len().max(1) as u64)?;
        memoria.escribir(0, datos)?;
        Ok(Fijo { memoria: Arc::new(memoria), tamano: datos.len() as u64 })
    }
}

impl Archivo for Fijo {
    fn leer(&self, _h: &Hilo, posicion: u64, d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        let mut trozo = [0u8; 1024];
        let mut hechos = 0usize;
        while d.restante() != 0 {
            let desde = posicion.saturating_add(hechos as u64);
            let n = (self.tamano.saturating_sub(desde) as usize).min(trozo.len()).min(d.restante());
            if n == 0 {
                break;
            }
            self.memoria.leer(desde, &mut trozo[..n])?;
            hechos += d.poner(&trozo[..n])?;
        }
        Ok(hechos)
    }

    fn posicionable(&self) -> bool {
        true
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(estado_de(modo::REGULAR, self.tamano))
    }

    fn mapear(&self, _h: &Hilo, escribible: bool) -> Res<Mapeable> {
        // Compartido y escribible no: lo ven todos los que lo reciben.
        if escribible {
            return Err(Errno::EACCES);
        }
        Ok(Mapeable::Memoria { memoria: self.memoria.clone(), tamano: self.tamano })
    }

    fn nombre(&self) -> String {
        String::from("/memfd:wayland-teclado (deleted)")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}
