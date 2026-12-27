//! Las funciones SDIO que ofrece un lector de tarjetas (wifi, Bluetooth): se
//! publican en el administrador y se le entregan a quien las tome.
//!
//! Es del hilo de su controlador. Cada cliente se atiende en un hilo propio
//! (`remoto::servir_aparte`), que habla con la tarjeta por el objeto que dio el
//! módulo.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{AparatoPublicado, Apertura, BusAparato, Cliente as Administrador};
use biblioteca as nv;
use controlador::buses::sdio::AparatoSdio;
use controlador::familias::buses::{CambioBus, Ofrecido};
use controlador::remoto::{self, Compuerta, Prestado};
use controlador::{Con, Fallo, Identidad};
use nv::interfaz::{modo_espera, senales};
use nv::sinc::Mutex;
use nv::{Canal, Error, Puerto};

/// Lo que se espera al dormir a que sus controladores estén quietos: el sistema
/// espera 5 s a todos.
const ESPERA_QUIETOS_MS: u32 = 2_000;

struct Publicada {
    id: u32,
    clave: u64,
    canal: Canal,
    lugar: String,
    funcion: Prestado<Box<dyn AparatoSdio>>,
}

pub struct Ofrecidos {
    /// La clave en el puerto del hilo de la próxima que se publique.
    siguiente: u64,
    /// La ruta del lector en el administrador, y su dirección.
    ruta: String,
    padre: u32,
    compuerta: Arc<Compuerta>,
    publicadas: Vec<Publicada>,
}

impl Ofrecidos {
    /// `base`: la primera de sus claves en el puerto del hilo.
    pub fn nuevos(base: u64, ruta: &str, padre: u32) -> Ofrecidos {
        Ofrecidos { siguiente: base, ruta: String::from(ruta), padre, compuerta: Arc::new(Compuerta::default()), publicadas: Vec::new() }
    }

    /// Una función que apareció o se fue.
    pub fn cambio(&mut self, c: CambioBus, administrador: Option<&Administrador>, puerto: &Puerto) -> Result<(), Fallo> {
        match c {
            CambioBus::Nuevo { lugar, que: Ofrecido::Sdio(f) } => {
                let administrador = administrador.ok_or_else(|| Fallo::ausente("la conexión con el administrador para publicar"))?;
                self.publicar(lugar, f, administrador, puerto)
            }
            CambioBus::Nuevo { lugar, .. } => Err(Fallo::no_soportado(&format!("publicar «{}», que no es una función SDIO", lugar))),
            CambioBus::Retirado { lugar } => {
                let mut fallo = None;
                while let Some(i) = self.publicadas.iter().position(|p| p.lugar == lugar) {
                    let p = self.publicadas.remove(i);
                    fallo = fallo.or(retirar(&p, administrador, puerto).err());
                }
                fallo.map_or(Ok(()), Err)
            }
        }
    }

    fn publicar(&mut self, lugar: String, f: Box<dyn AparatoSdio>, administrador: &Administrador, puerto: &Puerto) -> Result<(), Fallo> {
        let identidad = Identidad::sdio(f.fabricante(), f.aparato(), f.clase()).en_funcion(f.funcion());
        let que = AparatoPublicado {
            padre: self.padre,
            ..AparatoPublicado::nuevo(BusAparato::Sdio, identidad, &format!("sdio:{}/{}", self.ruta, lugar), "sdio")
        };
        let (nuestro, suyo) = Canal::crear().con("CanalCrear")?;
        let clave = self.siguiente;
        self.siguiente += 1;
        puerto.observar(&nuestro, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL).con("ObjetoEsperarAsincrono")?;
        let id = match administrador.publicar(&que, suyo) {
            Ok(id) => id,
            Err(e) => {
                let _ = puerto.cancelar_espera(clave);
                return Err(Fallo::sistema(&format!("administrador: PUBLICAR {}", que.ruta), e));
            }
        };
        self.publicadas.push(Publicada { id, clave, canal: nuestro, lugar, funcion: Arc::new(Mutex::new(f)) });
        Ok(())
    }

    /// Alguien pidió la función de esa clave, o el administrador la soltó.
    pub fn abrir(&mut self, clave: u64, puerto: &Puerto) -> Result<(), Fallo> {
        let Some(i) = self.publicadas.iter().position(|p| p.clave == clave) else { return Ok(()) };
        loop {
            match Apertura::leer(&self.publicadas[i].canal) {
                Ok(a) => {
                    let servidor = Box::new(remoto::sdio::Atendido::nuevo(Arc::clone(&self.publicadas[i].funcion)));
                    remoto::servir_aparte("sdio", a, servidor, &self.compuerta)?;
                }
                Err(Error::DebeEsperar) => return Ok(()),
                Err(Error::Interrumpido | Error::FormatoInvalido | Error::NoSoportado | Error::TipoIncorrecto) => {}
                Err(e) => {
                    let _ = puerto.cancelar_espera(clave);
                    let p = self.publicadas.remove(i);
                    return Err(Fallo::sistema(&format!("la función «{}» dejó de estar publicada", p.lugar), e));
                }
            }
        }
    }

    /// El sistema va a dormir. Devuelve cuántos no dijeron que están quietos.
    pub fn dormir(&self) -> u32 {
        self.compuerta.cerrar(ESPERA_QUIETOS_MS)
    }

    pub fn despertar(&self) {
        self.compuerta.abrir();
    }

    /// El controlador se suelta: quien use una función recibe `Ausente`.
    pub fn quitar(self, administrador: Option<&Administrador>, puerto: &Puerto) {
        self.compuerta.retirar();
        for p in &self.publicadas {
            if let Err(f) = retirar(p, administrador, puerto) {
                nv::eprintln!("disco: {}: {}", self.ruta, f);
            }
        }
    }
}

fn retirar(p: &Publicada, administrador: Option<&Administrador>, puerto: &Puerto) -> Result<(), Fallo> {
    let _ = puerto.cancelar_espera(p.clave);
    match administrador.map(|a| a.retirar(p.id)) {
        None | Some(Ok(()) | Err(Error::NoEncontrado)) => Ok(()),
        Some(Err(e)) => Err(Fallo::sistema(&format!("administrador: RETIRAR «{}»", p.lugar), e)),
    }
}
