//! Un servicio que la máquina anfitriona le presta a Nuvarok (un puntero
//! absoluto, el portapapeles, las carpetas compartidas), visto por el módulo que
//! lo usa. Quien habla con el anfitrión es el controlador de buses de ese
//! anfitrión; lo ofrece como `Ofrecido::Anfitrion` y el módulo que lo usa
//! aparece como cualquier aparato, con `Identidad::otro(BUS, [tipo])`.
//!
//! Qué operaciones hay, qué llevan y qué sucesos llegan lo dice el `tipo`; cada
//! uno está en la declaración del controlador que lo ofrece.

use alloc::string::String;
use alloc::vec::Vec;

use crate::avisos::Avisos;
use crate::fallo::Fallo;

/// Su bus en `Identidad::otro` y en `BusAparato::Otro`.
pub const BUS: &str = "anfitrion";
/// Lo que mide como mucho la carga de una operación, su respuesta o un suceso.
pub const MAX_CARGA: usize = 256 * 1024;

pub trait CanalAnfitrion: Send {
    /// Qué servicio es: `raton-vbox`, `raton-vmware`, `vmware`, `vbox-hgcm` o
    /// `spice`.
    fn tipo(&self) -> String;
    /// Hace una operación y devuelve su respuesta.
    fn pedir(&mut self, operacion: u32, carga: &[u8]) -> Result<Vec<u8>, Fallo>;
    /// Desde ahora, cada vez que haya sucesos se avisa con `aviso`.
    fn vigilar(&mut self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
    /// El próximo suceso del anfitrión; `None` si no hay.
    fn recoger(&mut self) -> Result<Option<Vec<u8>>, Fallo>;
    /// Quien lo usaba se fue: se deja de vigilar y se le devuelve al anfitrión
    /// lo que se le hubiera tomado.
    fn soltar(&mut self) {}
}
