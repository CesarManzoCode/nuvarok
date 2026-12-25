//! El firmware que un controlador le sube a su aparato.
//!
//! Los nombres son relativos a la carpeta de firmware y sin la extensión de
//! compresión: `rtl_nic/rtl8168h-2.fw`. Todo nombre que se pida aquí tiene que
//! estar en la lista `firmware` de `modulo!` (tal cual o por un patrón con `*` y
//! `?`): de ahí sale lo que lleva el paquete.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::fallo::{Causa, Fallo};

/// De dónde sale el firmware. La pone el servicio (`catalogo::Cliente`).
pub trait FuenteFirmware: Send + Sync {
    /// El contenido, ya descomprimido. Con `esperar`, si el paquete con todo
    /// todavía no se abrió, espera a que se abra o se sepa que no hay.
    fn leer(&self, nombre: &str, esperar: bool) -> Result<Vec<u8>, Fallo>;
}

/// El firmware, visto por un módulo.
#[derive(Clone)]
pub struct Firmware {
    fuente: Option<Arc<dyn FuenteFirmware>>,
}

impl Firmware {
    pub fn de(fuente: Arc<dyn FuenteFirmware>) -> Firmware {
        Firmware { fuente: Some(fuente) }
    }

    /// Sin ninguna fuente: todo pedido falla diciendo por qué.
    pub fn ninguno() -> Firmware {
        Firmware { fuente: None }
    }

    /// El contenido de `nombre`. Si el paquete que lo trae todavía no se puede
    /// leer (está en un disco que aún no arranca), espera. Si no está, el fallo
    /// dice qué archivo falta.
    pub fn leer(&self, nombre: &str) -> Result<Vec<u8>, Fallo> {
        self.pedir(nombre, true)
    }

    /// Como `leer`, sin esperar. Para los aparatos de los que depende llegar al
    /// medio de arranque: esperarían algo que depende de ellos.
    pub fn leer_ya(&self, nombre: &str) -> Result<Vec<u8>, Fallo> {
        self.pedir(nombre, false)
    }

    /// El primero de `nombres` que haya, con su nombre. El fallo los dice todos.
    pub fn primero<'a>(&self, nombres: &[&'a str]) -> Result<(&'a str, Vec<u8>), Fallo> {
        let mut fallos: Vec<String> = Vec::new();
        for nombre in nombres {
            match self.leer(nombre) {
                Ok(bytes) => return Ok((nombre, bytes)),
                Err(f) => fallos.push(f.texto),
            }
        }
        Err(Fallo::nuevo(Causa::FaltaFirmware, format!("no hay ninguno de los firmware que sirven: {}", fallos.join("; "))))
    }

    fn pedir(&self, nombre: &str, esperar: bool) -> Result<Vec<u8>, Fallo> {
        match &self.fuente {
            Some(f) => f.leer(nombre, esperar),
            None => Err(Fallo::nuevo(
                Causa::FaltaFirmware,
                format!("falta el firmware «{}»: el servicio no tiene conexión con el catálogo de controladores", nombre),
            )),
        }
    }
}
