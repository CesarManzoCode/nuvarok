//! Lo que se dicen `sistema`, el servicio `integracion` y el escritorio. Son
//! mensajes sueltos por un canal, sin respuesta: `[qué u32][sus datos]`.

use alloc::string::String;
use alloc::vec::Vec;

use crate::codec::{Escritor, Lector};

/// El canal del escritorio (y el de `sistema`) con el servicio.
pub const NOMBRE_CANAL: &str = "integracion";

/// Si Nuvarok corre dentro de una máquina virtual: el procesador lo dice
/// (`CPUID` 1, bit 31 de `ECX`). Fuera de una no hay con quién integrarse y el
/// servicio ni se prepara.
pub fn hay_anfitrion() -> bool {
    core::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0
}

mod que {
    pub const ARCHIVOS: u32 = 1;
    pub const SESION: u32 = 2;
    pub const COPIAR: u32 = 16;
    pub const TEXTO: u32 = 17;
    pub const MEDIDA: u32 = 18;
    pub const AVISO: u32 = 19;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mensaje {
    /// De `sistema`: con una manija, una conexión con `archivos` del dueño de
    /// la máquina, para montar las carpetas compartidas.
    Archivos,
    /// De `sistema`: entra `persona`. Con dos manijas: una conexión suya con
    /// `archivos` y el canal de su escritorio.
    Sesion { persona: String },
    /// Del escritorio: su portapapeles tiene ahora este texto.
    Copiar(String),
    /// Al escritorio: el portapapeles del anfitrión tiene este texto.
    Texto(String),
    /// Al escritorio: el anfitrión pide que la pantalla mida esto.
    Medida { pantalla: u32, ancho: u32, alto: u32 },
    /// Al escritorio: algo que mostrarle a la persona.
    Aviso { titulo: String, texto: String },
}

impl Mensaje {
    pub fn escribir(&self) -> Vec<u8> {
        let mut e = Escritor::default();
        match self {
            Mensaje::Archivos => e.u32(que::ARCHIVOS),
            Mensaje::Sesion { persona } => e.u32(que::SESION).texto(persona),
            Mensaje::Copiar(t) => e.u32(que::COPIAR).texto(t),
            Mensaje::Texto(t) => e.u32(que::TEXTO).texto(t),
            Mensaje::Medida { pantalla, ancho, alto } => e.u32(que::MEDIDA).u32(*pantalla).u32(*ancho).u32(*alto),
            Mensaje::Aviso { titulo, texto } => e.u32(que::AVISO).texto(titulo).texto(texto),
        };
        e.0
    }

    pub fn leer(datos: &[u8]) -> Option<Mensaje> {
        let mut l = Lector(datos);
        Some(match l.u32().ok()? {
            que::ARCHIVOS => Mensaje::Archivos,
            que::SESION => Mensaje::Sesion { persona: l.texto().ok()? },
            que::COPIAR => Mensaje::Copiar(l.texto().ok()?),
            que::TEXTO => Mensaje::Texto(l.texto().ok()?),
            que::MEDIDA => Mensaje::Medida { pantalla: l.u32().ok()?, ancho: l.u32().ok()?, alto: l.u32().ok()? },
            que::AVISO => Mensaje::Aviso { titulo: l.texto().ok()?, texto: l.texto().ok()? },
            _ => return None,
        })
    }
}
