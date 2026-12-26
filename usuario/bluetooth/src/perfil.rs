//! El punto de extensión para perfiles dentro del servicio.
//!
//! Un perfil usa la pila (L2CAP, GATT, SDP, RFCOMM, voz e isócronos) y recibe
//! lo que ella cuenta. Se agrega con un archivo en `perfiles/` y una línea en
//! `perfiles::todos`.

use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_pila::datos::Direccion;
use bluetooth_pila::{Pila, Suceso};

/// Lo que un perfil tiene a mano.
pub struct Contexto<'a> {
    pub pila: &'a mut Pila,
    /// Reloj monótono, en ns.
    pub ahora: i64,
    /// Textos para quien esté suscrito.
    pub avisos: &'a mut Vec<String>,
}

pub trait Perfil: Send {
    fn nombre(&self) -> &'static str;

    /// Una vez, al arrancar: publicar servicios (SDP, GATT), escuchar PSM y
    /// canales de RFCOMM. La pila los conserva aunque el chip se reinicie.
    fn instalar(&mut self, _ctx: &mut Contexto) {}

    fn conectado(&mut self, _ctx: &mut Contexto, _d: Direccion) {}

    fn desconectado(&mut self, _ctx: &mut Contexto, _d: Direccion) {}

    /// Un suceso de la pila. `true` si era suyo y nadie más debe verlo.
    fn suceso(&mut self, _ctx: &mut Contexto, _s: &Suceso) -> bool {
        false
    }

    /// Un pedido de un cliente del servicio.
    fn pedir(&mut self, _ctx: &mut Contexto, _d: Direccion, _datos: &[u8]) -> Result<Vec<u8>, String> {
        Err(String::from("este perfil no recibe pedidos"))
    }

    /// Lo que sabe de un aparato, en una línea.
    fn detalle(&self, _d: Direccion) -> Option<String> {
        None
    }

    /// El próximo instante en que quiere [`Perfil::tic`].
    fn plazo(&self) -> Option<i64> {
        None
    }

    fn tic(&mut self, _ctx: &mut Contexto) {}
}
