//! Un enlace que mira lo que llega del chip antes de entregarlo. Los chips
//! avisan de sus cuelgues y mandan sus volcados como sucesos de fabricante: el
//! módulo del chip los reconoce aquí, sin que el servicio tenga que saber de
//! ningún fabricante.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::Fallo;
use controlador::familias::bluetooth::{
    Capacidades, ErrorEnvio, FormatoVoz, Novedades, PaqueteHci, TipoHci, Transporte,
};

use crate::Enlace;

/// Qué hacer con un paquete llegado.
pub enum Vigilia {
    /// Sigue hacia el servicio.
    Pasa,
    /// Era del módulo.
    Consumir,
    /// El chip se colgó: el texto completo de lo que se vio. El paquete no
    /// sigue y el servicio recupera el chip.
    Averia(String),
}

/// Lo que mira los paquetes.
pub type Vigia = Box<dyn FnMut(&PaqueteHci) -> Vigilia + Send>;

pub struct Vigilado<E: Enlace> {
    enlace: E,
    vigia: Vigia,
}

impl<E: Enlace> Vigilado<E> {
    pub fn nuevo(enlace: E, vigia: Vigia) -> Vigilado<E> {
        Vigilado { enlace, vigia }
    }

    /// El enlace de abajo, para lo propio de su transporte.
    pub fn enlace(&mut self) -> &mut E {
        &mut self.enlace
    }

    fn filtrar(&mut self, mut novedades: Novedades) -> Novedades {
        let llegados = core::mem::take(&mut novedades.paquetes);
        for p in llegados {
            match (self.vigia)(&p) {
                Vigilia::Pasa => novedades.paquetes.push(p),
                Vigilia::Consumir => {}
                Vigilia::Averia(texto) => novedades.averia = novedades.averia.take().or(Some(texto)),
            }
        }
        novedades
    }
}

impl<E: Enlace> Enlace for Vigilado<E> {
    fn transporte(&self) -> Transporte {
        self.enlace.transporte()
    }

    fn capacidades(&self) -> Capacidades {
        self.enlace.capacidades()
    }

    fn enviar(&mut self, tipo: TipoHci, datos: &[u8]) -> Result<(), ErrorEnvio> {
        self.enlace.enviar(tipo, datos)
    }

    fn esperar(&mut self, plazo_ms: u32) -> Result<Option<PaqueteHci>, Fallo> {
        self.enlace.esperar(plazo_ms)
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.enlace.arrancar()
    }

    fn detener(&mut self) {
        self.enlace.detener();
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        let n = self.enlace.atender(numero, paquete);
        self.filtrar(n)
    }

    fn plazo(&self) -> Option<i64> {
        self.enlace.plazo()
    }

    fn vencer(&mut self, ahora: i64) -> Novedades {
        let n = self.enlace.vencer(ahora);
        self.filtrar(n)
    }

    fn voz(&mut self, conexiones: u8, formato: FormatoVoz) -> Result<(), Fallo> {
        self.enlace.voz(conexiones, formato)
    }

    fn suspender(&mut self, despertar: bool) -> Vec<String> {
        self.enlace.suspender(despertar)
    }

    fn reanudar(&mut self) -> Result<(), Fallo> {
        self.enlace.reanudar()
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.enlace.reiniciar()
    }

    fn ausente(&self) -> bool {
        self.enlace.ausente()
    }

    fn describir(&self) -> String {
        self.enlace.describir()
    }
}
