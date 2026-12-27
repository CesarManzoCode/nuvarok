//! Lo que hablan los aparatos PS/2, sin el controlador que los conecta: los
//! códigos de los teclados (`teclado`), los ratones estándar (`raton`) y la
//! interfaz para los protocolos propios de Synaptics, Elan o ALPS (`Protocolo`).
//!
//! # Cómo se escribe un protocolo propio
//! Una función `Detectar` pregunta al aparato quién es con `Puerto::orden` (y
//! `en_rodajas`, el modo en que varios fabricantes reciben un byte). Si es de
//! los suyos devuelve su `Protocolo` ya configurado; si no, `None` dejando el
//! aparato como estaba o reiniciado. El controlador la llama antes que al
//! protocolo estándar.

#![no_std]

extern crate alloc;

pub mod alps;
pub mod cypress;
pub mod elantech;
pub mod focaltech;
pub mod lifebook;
pub mod panel;
pub mod raton;
pub mod sentelic;
pub mod synaptics;
mod tablas;

pub mod teclado;
pub mod trackpoint;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::entrada::{Ajuste, InfoAparato, Salida};

/// Órdenes a un aparato PS/2.
pub mod orden {
    pub const ESCALA_1_A_1: u8 = 0xe6;
    pub const RESOLUCION: u8 = 0xe8;
    pub const ESTADO: u8 = 0xe9;
    pub const LUCES: u8 = 0xed;
    pub const JUEGO: u8 = 0xf0;
    pub const IDENTIFICAR: u8 = 0xf2;
    /// Frecuencia de informes en un ratón; repetición en un teclado.
    pub const FRECUENCIA: u8 = 0xf3;
    pub const ENCENDER: u8 = 0xf4;
    pub const APAGAR: u8 = 0xf5;
    /// Todas las teclas mandan pulsar y soltar (juego 3).
    pub const PULSAR_Y_SOLTAR: u8 = 0xf8;
    pub const REINICIAR: u8 = 0xff;
}

/// El puerto de un aparato, para mandarle órdenes y leer sus respuestas.
pub trait Puerto {
    /// Manda `orden` y sus argumentos (cada byte espera su confirmación) y lee
    /// la respuesta, que llena `respuesta`.
    fn orden(&mut self, orden: u8, argumentos: &[u8], respuesta: &mut [u8]) -> Result<(), Fallo>;

    /// Manda un byte suelto y devuelve lo que el aparato conteste, sea o no una
    /// confirmación: algunos paneles usan el rechazo como parte de su órden.
    fn crudo(&mut self, _byte: u8) -> Result<u8, Fallo> {
        Err(Fallo::no_soportado("mandar un byte sin esperar confirmación"))
    }

    /// Los `_HID` y `_CID` con que el firmware describe el puntero; vacío si no
    /// se conocen. Algunos paneles solo se reconocen así.
    fn identificadores(&self) -> Vec<String> {
        Vec::new()
    }

    /// El nombre de producto del equipo según su firmware (SMBIOS), si quien
    /// implementa el puerto lo sabe.
    fn equipo(&self) -> Option<String> {
        None
    }
}

/// Manda un byte en cuatro trozos de dos bits con la orden de resolución: así
/// reciben sus órdenes propias varios paneles.
pub fn en_rodajas(puerto: &mut dyn Puerto, byte: u8) -> Result<(), Fallo> {
    puerto.orden(orden::ESCALA_1_A_1, &[], &mut [])?;
    for corrimiento in [6u8, 4, 2, 0] {
        puerto.orden(orden::RESOLUCION, &[byte >> corrimiento & 3], &mut [])?;
    }
    Ok(())
}

/// Cómo se lee lo que manda un puntero PS/2.
pub trait Protocolo: Send {
    /// Nombre, clase y capacidades; el número y la ruta los pone el controlador.
    fn aparato(&self) -> InfoAparato;
    /// Llegó un byte de sus informes. Los cambios van con el número `aparato`.
    fn byte(&mut self, byte: u8, aparato: u16, salida: &mut Salida);
    /// No está a medias de un paquete.
    fn al_principio(&self) -> bool;
    /// Pasó demasiado tiempo entre bytes: se tira el paquete a medias.
    fn cortar(&mut self);
    /// Vuelve a configurar un aparato recién reiniciado, sin encender los
    /// informes (tras dormir o al reconectarlo).
    fn reiniciar(&mut self, puerto: &mut dyn Puerto) -> Result<(), Fallo>;
    fn ajustar(&mut self, _puerto: &mut dyn Puerto, _ajuste: Ajuste) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("ese ajuste en este puntero"))
    }
}

/// Reconoce un aparato recién reiniciado y devuelve cómo leerlo.
pub type Detectar = fn(&mut dyn Puerto) -> Result<Option<Box<dyn Protocolo>>, Fallo>;
