//! Un códec de HD Audio (High Definition Audio Specification 1.0a).
//!
//! Su identidad es `Identidad::hda(identificador, subsistema, revisión)`, con la
//! revisión reducida a los 16 bits bajos (revisión de fabricante y *stepping*).

use crate::avisos::Avisos;
use crate::fallo::Fallo;

/// Lo que ve el módulo de un códec: sus órdenes. Los flujos y el DMA son del
/// controlador de HD Audio, que implementa esto.
pub trait CodecHda: Send {
    /// Dirección del códec en el enlace.
    fn direccion(&self) -> u8;
    /// Fabricante en la mitad alta y aparato en la baja.
    fn identificador(&self) -> u32;
    /// El del equipo, que el códec da en su grupo de función de audio; 0 si no
    /// lo da.
    fn subsistema(&self) -> u32;
    /// El del controlador PCI (fabricante, subsistema): con el del códec
    /// identifica el modelo del equipo.
    fn subsistema_controlador(&self) -> (u16, u16);
    fn revision(&self) -> u32;
    /// Manda un verbo de 12 bits con 8 de dato a un nodo y espera su respuesta.
    fn verbo(&self, nodo: u8, verbo: u16, dato: u8) -> Result<u32, Fallo>;
    /// Uno de 4 bits con 16 de dato (formato, amplificadores, coeficientes).
    fn verbo_largo(&self, nodo: u8, verbo: u8, dato: u16) -> Result<u32, Fallo>;
    /// Las respuestas que el códec manda sin que se las pidan llegan como el
    /// aviso `aviso`, con la respuesta en `datos[0]`.
    fn avisar_espontaneas(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;

    /// `GET_PARAMETER`.
    fn parametro(&self, nodo: u8, cual: u8) -> Result<u32, Fallo> {
        self.verbo(nodo, 0xf00, cual)
    }
}
