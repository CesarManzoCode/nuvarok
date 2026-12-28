//! El transporte de los mensajes, que pone la plataforma: los buzones en la
//! memoria del DSP, sus registros de aviso y la espera de la respuesta.

use alloc::vec::Vec;

use controlador::Fallo;

/// La respuesta a un mensaje IPC 4.
#[derive(Default)]
pub struct Respuesta4 {
    pub primario: u32,
    pub extension: u32,
    pub datos: Vec<u8>,
}

pub trait Buzon {
    /// IPC 3: manda el mensaje entero (con su cabecera) y devuelve la respuesta
    /// entera. Mientras espera, la plataforma atiende los avisos del DSP.
    fn pedir3(&mut self, mensaje: &[u8]) -> Result<Vec<u8>, Fallo>;

    /// IPC 4: las dos palabras de la cabecera y los datos del buzón; con
    /// `respuesta_max` 0 no se leen datos de vuelta.
    fn pedir4(&mut self, primario: u32, extension: u32, datos: &[u8], respuesta_max: usize) -> Result<Respuesta4, Fallo>;
}
