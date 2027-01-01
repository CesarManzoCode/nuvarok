//! `/proc`, `/sys` y `/dev`: archivos que se escriben al leerlos.
//!
//! `motor` da los tipos de nodo (carpetas, texto generado, enlaces, aparatos);
//! los demás módulos solo dicen qué hay en cada ruta. Lo que se sabe de la
//! máquina sale de `maquina`, que pide el recurso de estadísticas del núcleo.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;

use crate::archivo::{Archivo, Nodo};
use crate::errno::Res;
use crate::hilo::Hilo;

mod aparatos;
mod asound;
mod dev;
mod maquina;
mod motor;
mod procesos;
mod sys;
mod sysctl;
mod udev;
mod uno;
mod vivos;

pub use maquina::tomar_recursos;
pub use motor::proceso_de_carpeta;

/// Abre un aparato con banderas `o::*`.
pub type AbrirAparato = Box<dyn Fn(&Hilo, u32) -> Res<Arc<dyn Archivo>> + Send + Sync>;

/// Un aparato de `/dev`.
pub struct Aparato {
    /// Dentro de `/dev` (`null`, `snd/pcmC0D0p`).
    pub ruta: String,
    /// `modo::CARACTERES` o `modo::BLOQUES`, con permisos.
    pub modo: u32,
    pub grupo: u32,
    pub mayor: u32,
    pub menor: u32,
    pub abrir: AbrirAparato,
}

pub static APARATOS: Mutex<Vec<Arc<Aparato>>> = Mutex::new(Vec::new());

/// Agrega un aparato a `/dev`. Cada parte registra los suyos al arrancar
/// (`terminal::arrancar`, `sonido::arrancar`).
pub fn registrar(a: Aparato) {
    APARATOS.tomar().push(Arc::new(a));
}

/// Raíz de un `/proc` que muestra los procesos del espacio número `vista` (0 =
/// los de la distribución), con los números de ahí.
pub fn raiz_proc(vista: u64) -> Arc<dyn Nodo> {
    Arc::new(procesos::raiz(vista))
}

/// Raíz de un `cgroup2`.
pub fn raiz_cgroup() -> Arc<dyn Nodo> {
    Arc::new(sys::raiz_cgroup())
}

/// Raíz de `/sys`.
pub fn raiz_sys() -> Arc<dyn Nodo> {
    Arc::new(sys::raiz())
}

/// Raíz de `/run/udev`: lo que `libudev` lee de cada aparato. No hay demonio,
/// así que no hay `control`.
pub fn raiz_udev() -> Arc<dyn Nodo> {
    Arc::new(udev::raiz())
}

/// Raíz de `/dev`. `/dev/shm` y `/dev/pts` son carpetas vacías donde montar.
pub fn raiz_dev() -> Arc<dyn Nodo> {
    Arc::new(dev::raiz())
}
