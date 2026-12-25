//! Qué virtualización tiene la máquina (SVM de AMD o VT-x de Intel) y su
//! habilitación en cada CPU.

use alloc::boxed::Box;
use alloc::sync::Arc;

use comun::llamadas::Error;

use super::maquina::Maquina;
use super::respaldo::{Capacidades, Respaldo};
use super::{amd, intel};
use crate::tareas::Grupo;

/// Lo que ofrece el procesador, según su fabricante.
#[derive(Clone, Copy)]
pub enum Soporte {
    Svm(&'static amd::Soporte),
    Vmx(&'static intel::Soporte),
}

impl Soporte {
    pub fn capacidades(self) -> Capacidades {
        match self {
            Soporte::Svm(s) => s.capacidades(),
            Soporte::Vmx(s) => s.capacidades(),
        }
    }

    /// Lo propio del fabricante para un procesador virtual nuevo de
    /// `maquina`, en modo real desde `entrada`.
    pub fn crear_respaldo(self, maquina: &Maquina, grupo: Arc<Grupo>, entrada: u64) -> Result<Box<dyn Respaldo>, Error> {
        match self {
            Soporte::Svm(s) => amd::crear_respaldo(s, maquina, grupo, entrada),
            Soporte::Vmx(s) => intel::crear_respaldo(s, maquina, grupo, entrada),
        }
    }
}

/// Habilita la virtualización en la CPU que ejecuta. Se llama en cada CPU
/// después de `cpu` y `memoria`. Si no hay, o el firmware la apagó, lo deja
/// escrito en el registro y las llamadas devuelven `NoSoportado`.
pub fn iniciar_cpu() {
    if intel::anunciada() {
        intel::iniciar_cpu();
    } else {
        amd::iniciar_cpu();
    }
}

/// Lo que ofrece el procesador, o `NoSoportado` si no se puede usar.
pub fn soporte() -> Result<Soporte, Error> {
    if intel::anunciada() {
        intel::soporte().map(Soporte::Vmx)
    } else {
        amd::soporte().map(Soporte::Svm)
    }
}

/// Indica si la virtualización está disponible.
pub fn disponible() -> bool {
    soporte().is_ok()
}

/// Deja la virtualización lista para que esta CPU pierda su estado
/// (suspensión). Con interrupciones apagadas; `reanudar_cpu` la repone. En
/// AMD no hay nada que hacer: `energia` guarda EFER y VM_HSAVE_PA.
pub fn suspender_cpu() {
    intel::suspender_cpu();
}

/// Repone lo que quitó `suspender_cpu`, en la misma CPU.
pub fn reanudar_cpu() {
    intel::reanudar_cpu();
}

/// Apaga para siempre la virtualización en esta CPU (parada, apagado,
/// reinicio o fallo del núcleo): en VT-x la operación VMX bloquea INIT. Sin
/// candados; se puede llamar varias veces y desde un manejador de NMI.
pub fn apagar_cpu() {
    intel::apagar_cpu();
}
