//! Sincronización del núcleo.
//!
//! - `Candado<T>`: exclusión mutua giratoria de tickets (orden de llegada), que
//!   apaga las interrupciones mientras se tiene y detecta esperas de más de 5 s.
//! - `CandadoLectura<T>`: varios lectores o un escritor, giratorio, con
//!   preferencia al escritor para que no se quede esperando para siempre.
//! - `Una<T>`: valor que se inicia una sola vez y después solo se lee.
//!
//! `Cerrojo<T>` (durmiente, con herencia de prioridad) y `Rcu` dependen de los
//! hilos y del planificador; se escriben junto con la pieza `tareas`.
//!
//! Regla general: nunca se duerme ni se cede el procesador con un candado
//! giratorio tomado, y ninguna sección con candado tarda más que lo
//! indispensable (ver la declaración `sinc`).

mod candado;
mod espera;
mod lectura;
mod una;

pub use candado::{Candado, GuardaCandado};
pub use espera::LIMITE_ESPERA_NS;
pub(crate) use espera::Vigilancia;
pub use lectura::{CandadoLectura, GuardaEscritura, GuardaLectura};
pub use una::Una;
