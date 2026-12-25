//! Lo que comparten los módulos de la familia `buses`: recursos del ACPI,
//! esperas, puertos de E/S, la capa SMBus con su protección de memorias y
//! reguladores, y el marco de las líneas GPIO.

#![no_std]

extern crate alloc;

pub mod acpi;
pub mod espera;
pub mod fijo;
pub mod gpio;
pub mod i3c;
pub mod puertos;
pub mod smbus;

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca::sinc::Mutex;

/// Líneas que guarda un diario.
const MAX_DIARIO: usize = 128;

/// Lo que se comparte entre el controlador y lo que ofrece: diario y si el
/// aparato sigue ahí o está suspendido.
#[derive(Default)]
pub struct Estado {
    lineas: Mutex<Vec<String>>,
    ausente: AtomicBool,
    suspendido: AtomicBool,
}

impl Estado {
    pub fn anotar(&self, linea: impl Into<String>) {
        let mut lineas = self.lineas.tomar();
        if lineas.len() >= MAX_DIARIO {
            lineas.remove(MAX_DIARIO / 2);
        }
        lineas.push(linea.into());
    }

    /// Queda en el diario y sale en la pantalla.
    pub fn avisar(&self, aparato: &str, linea: impl Into<String>) {
        let linea = linea.into();
        biblioteca::eprintln!("{}: {}", aparato, linea);
        self.anotar(linea);
    }

    pub fn diario(&self) -> Vec<String> {
        self.lineas.tomar().clone()
    }

    pub fn ausente(&self) -> bool {
        self.ausente.load(Ordering::Relaxed)
    }

    pub fn marcar_ausente(&self) {
        self.ausente.store(true, Ordering::Relaxed);
    }

    pub fn suspendido(&self) -> bool {
        self.suspendido.load(Ordering::Acquire)
    }

    pub fn suspender(&self, si: bool) {
        self.suspendido.store(si, Ordering::Release);
    }

    /// El fallo que corresponde si ahora no se puede tocar el aparato.
    pub fn usable(&self, que: &str) -> Result<(), controlador::Fallo> {
        if self.ausente() {
            return Err(controlador::Fallo::ausente(que));
        }
        if self.suspendido() {
            return Err(controlador::Fallo::nuevo(
                controlador::Causa::Suspendido,
                alloc::format!("{}: el controlador está suspendido", que),
            ));
        }
        Ok(())
    }
}
