//! Un aparato paravirtual de Xen (red, disco, consola…): sus claves en XenStore y
//! las de su dorso, las páginas que se le conceden a ese dominio y los puertos de
//! sucesos con él. Lo da el módulo de los buses de Xen; llega a su controlador
//! como `AparatoModulo::Otro { bus: "xen" }`.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Memoria;

use crate::avisos::Avisos;
use crate::fallo::Fallo;

/// El nombre del bus en `Identidad::otro` y en `AparatoModulo::Otro`.
pub const BUS: &str = "xen";

pub trait AparatoXen: Send {
    /// El tipo en XenStore: `vif`, `vbd`, `console`…
    fn tipo(&self) -> String;
    /// El dominio que tiene el dorso.
    fn dorso(&self) -> u16;
    /// Una clave propia; `None` si no está.
    fn leer(&self, clave: &str) -> Result<Option<String>, Fallo>;
    /// Una clave del dorso.
    fn leer_dorso(&self, clave: &str) -> Result<Option<String>, Fallo>;
    /// Escribe claves propias, todas en una transacción.
    fn escribir(&self, pares: &[(&str, &str)]) -> Result<(), Fallo>;
    /// Cada cambio del estado del dorso llega como el aviso `aviso`.
    fn vigilar(&mut self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
    /// Concede al dorso las páginas de `memoria` (una referencia por página).
    fn conceder(&mut self, memoria: &Memoria, largo: usize, solo_lectura: bool) -> Result<Vec<u32>, Fallo>;
    /// Retira concesiones. Una que el dorso todavía use queda sin retirar y es un
    /// fallo: esa memoria no se puede reutilizar.
    fn revocar(&mut self, referencias: &[u32]) -> Result<(), Fallo>;
    /// Un puerto de sucesos para que el dorso se conecte; lo que mande llega
    /// como el aviso `aviso`.
    fn abrir_puerto(&mut self, avisos: &Avisos, aviso: u32) -> Result<u32, Fallo>;
    fn notificar(&self, puerto: u32) -> Result<(), Fallo>;
    fn cerrar_puerto(&mut self, puerto: u32) -> Result<(), Fallo>;
    /// El aparato ya no está en XenStore.
    fn retirado(&self) -> bool;
}
