//! virtio-rng: llena con azar los búferes que el conductor ofrece.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;

use super::transporte::{Colas, Modelo};
use super::Falla;

/// De dónde sale el azar.
pub trait Fuente: Send {
    fn llenar(&mut self, destino: &mut [u8]) -> Result<(), String>;
}

/// El generador del núcleo.
pub struct AzarDelNucleo;

impl Fuente for AzarDelNucleo {
    fn llenar(&mut self, destino: &mut [u8]) -> Result<(), String> {
        nv::llamada::azar_obtener(destino).map_err(|e| format!("AzarObtener: {}", e.nombre()))
    }
}

/// Lo más que se llena por búfer (el conductor vuelve a pedir).
const MAXIMO_POR_BUFER: usize = 64 * 1024;

pub struct Entropia {
    fuente: Box<dyn Fuente>,
    entregados: u64,
}

impl Entropia {
    pub fn nueva(fuente: Box<dyn Fuente>) -> Entropia {
        Entropia { fuente, entregados: 0 }
    }

    pub fn del_nucleo() -> Entropia {
        Entropia::nueva(Box::new(AzarDelNucleo))
    }

    /// Bytes de azar entregados.
    pub fn entregados(&self) -> u64 {
        self.entregados
    }
}

impl Modelo for Entropia {
    fn tipo(&self) -> u16 {
        4
    }

    fn nombre(&self) -> &'static str {
        "virtio-rng"
    }

    fn clase(&self) -> u32 {
        0x00_FF_00
    }

    fn caracteristicas(&self) -> u64 {
        0
    }

    fn numero_colas(&self) -> u16 {
        1
    }

    fn configuracion(&self) -> Vec<u8> {
        Vec::new()
    }

    fn atender(&mut self, cola: u16, colas: &mut Colas<'_>) -> Result<(), Falla> {
        colas.vaciar_cola(cola, |m, c| {
            let n = (c.largo_escritura() as usize).min(MAXIMO_POR_BUFER);
            let mut datos = vec![0u8; n];
            self.fuente.llenar(&mut datos).map_err(Falla::nueva)?;
            c.escribir(m, 0, &datos)?;
            self.entregados += n as u64;
            Ok(n as u32)
        })
    }
}
