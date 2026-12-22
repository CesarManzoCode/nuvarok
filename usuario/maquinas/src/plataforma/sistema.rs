//! Puertos de control de la placa: reinicio (`0xCF9`), control A (`0x92`) y
//! los códigos POST (`0x80`), que se guardan para el volcado.

use core::sync::atomic::{AtomicU8, Ordering};

use super::bus::Isa;

/// Lo que un aparato puede pedirle a la máquina.
pub trait Mandos: Send + Sync {
    fn pedir_reinicio(&self);
    fn pedir_apagado(&self);
}

#[derive(Default)]
pub struct Sistema {
    mandos: biblioteca::sinc::Una<alloc::sync::Arc<dyn Mandos>>,
    post: AtomicU8,
    reinicio: AtomicU8,
}

impl Sistema {
    pub fn conectar(&self, mandos: alloc::sync::Arc<dyn Mandos>) {
        // Se conecta una sola vez, al armar la máquina.
        let _ = self.mandos.iniciar(mandos);
    }

    pub fn post(&self) -> u8 {
        self.post.load(Ordering::Relaxed)
    }

    fn reiniciar_maquina(&self) {
        if let Some(m) = self.mandos.obtener() {
            m.pedir_reinicio();
        }
    }

    /// Escritura de un byte en `0xCF9`: el bit 2 dispara el reinicio.
    pub fn escribir_reinicio(&self, valor: u8) {
        self.reinicio.store(valor & !4, Ordering::Relaxed);
        if valor & 4 != 0 {
            self.reiniciar_maquina();
        }
    }

    pub fn leer_reinicio(&self) -> u8 {
        self.reinicio.load(Ordering::Relaxed)
    }
}

impl Isa for Sistema {
    fn leer_puerto(&self, puerto: u16) -> u8 {
        match puerto {
            0x80 => self.post(),
            // A20 siempre abierta.
            0x92 => 2,
            _ => 0xFF,
        }
    }

    fn escribir_puerto(&self, puerto: u16, valor: u8) {
        match puerto {
            0x80 => self.post.store(valor, Ordering::Relaxed),
            0x92 if valor & 1 != 0 => self.reiniciar_maquina(),
            _ => {}
        }
    }

    fn reiniciar_isa(&self) {
        self.reinicio.store(0, Ordering::Relaxed);
    }
}
