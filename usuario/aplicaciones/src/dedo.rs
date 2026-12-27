//! El dedo en un diálogo de super sudo: mientras está abierto se puede poner el
//! dedo en el lector en vez de escribir la clave.

use entorno::ancla::{Ancla, huella};
use nv::interfaz::Instante as Plazo;
use nv::tiempo::{Duracion, Instante};

use biblioteca as nv;

pub const AVISO: &str = "También puede poner el dedo en el lector.";

/// Una lectura en curso en `ancla`.
pub struct Dedo {
    proxima: Instante,
}

pub enum Mirada {
    Sigue,
    Levantado,
    /// Ya no se lee: queda la clave.
    No(alloc::string::String),
}

impl Dedo {
    /// `None` si la persona no lo permitió o no se puede leer: solo la clave.
    pub fn pedir(ancla: &Ancla, protecciones: u32, minutos: u32) -> Option<Dedo> {
        match ancla.huella_levantar(protecciones, minutos) {
            Ok(()) => Some(Dedo { proxima: Instante::ahora() }),
            Err(f) => {
                if f.error != nv::Error::NoEncontrado {
                    nv::eprintln!("aplicaciones: super sudo sin huella: {}", f);
                }
                None
            }
        }
    }

    /// Cuándo volver a mirar.
    pub fn plazo(&self) -> Plazo {
        self.proxima.plazo()
    }

    pub fn mirar(&mut self, ancla: &Ancla) -> Mirada {
        if !self.proxima.vencido() {
            return Mirada::Sigue;
        }
        self.proxima = Instante::ahora().mas(Duracion::desde_ms(200));
        match ancla.huella_estado() {
            Ok((huella::ESPERA, _)) => Mirada::Sigue,
            Ok((huella::LEVANTADO, _)) => Mirada::Levantado,
            Ok((_, texto)) => Mirada::No(texto),
            Err(f) => Mirada::No(f.texto),
        }
    }

    /// Deja de leer (se contestó con la clave o se cerró el diálogo).
    pub fn soltar(self, ancla: &Ancla) {
        if let Err(f) = ancla.huella_cancelar() {
            nv::eprintln!("aplicaciones: la lectura de huella no se pudo cancelar: {}", f);
        }
    }
}
