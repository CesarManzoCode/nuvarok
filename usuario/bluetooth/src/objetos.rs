//! El perfil `objetos` (OBEX: enviar y recibir archivos, explorar un aparato,
//! su agenda y sus mensajes) visto desde un cliente. Cada operación empieza un
//! trabajo en el servicio y contesta enseguida; `ESTADO` dice cómo va y, al
//! terminar, su resultado.
//!
//! Lo que el servicio lee o escribe lo hace con la conexión con `archivos` que
//! adjunta quien lo pide: nunca con permisos que esa persona no tenga.

use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_pila::datos::Lector;

use crate::protocolo::{self, Escritor};

pub const PERFIL: &str = "objetos";

pub mod op {
    /// Rutas de los archivos a enviar (con `archivos` adjunto).
    pub const ENVIAR: u8 = 1;
    /// Sin textos.
    pub const ESTADO: u8 = 2;
    /// Carpeta donde guardar lo que ese aparato mande (con `archivos`).
    pub const RECIBIR: u8 = 3;
    pub const DEJAR: u8 = 4;
    pub const CANCELAR: u8 = 5;
    /// FTP: carpeta del aparato.
    pub const LISTAR: u8 = 6;
    /// FTP: archivo del aparato y carpeta local.
    pub const BAJAR: u8 = 7;
    /// FTP: archivo local y carpeta del aparato.
    pub const SUBIR: u8 = 8;
    /// FTP: archivo o carpeta del aparato.
    pub const BORRAR: u8 = 9;
    /// FTP: carpeta nueva en el aparato.
    pub const CARPETA: u8 = 10;
    /// PBAP: agenda (p. ej. `telecom/pb.vcf`) y archivo local.
    pub const AGENDA: u8 = 11;
    /// MAP: carpeta de mensajes.
    pub const MENSAJES: u8 = 12;
    /// MAP: identificador del mensaje y archivo local.
    pub const MENSAJE: u8 = 13;
}

/// `[op][textos…]`.
pub fn pedido(op: u8, textos: &[&str]) -> Vec<u8> {
    let mut e = Escritor::default();
    e.u8(op);
    for t in textos {
        e.texto(t);
    }
    e.0
}

/// Cómo va el trabajo en curso.
#[derive(Clone, Debug, Default)]
pub struct Estado {
    pub ocupado: bool,
    /// Lo que pasa o, al terminar, el resultado.
    pub texto: String,
}

impl Estado {
    pub fn escribir(&self) -> Vec<u8> {
        let mut e = Escritor::default();
        e.u8(u8::from(self.ocupado)).texto(&self.texto);
        e.0
    }

    pub fn leer(datos: &[u8]) -> Option<Estado> {
        let mut l = Lector::nuevo(datos);
        Some(Estado { ocupado: l.u8()? != 0, texto: protocolo::texto(&mut l)? })
    }
}
