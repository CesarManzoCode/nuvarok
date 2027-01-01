//! Los archivos que ve un programa: resolver rutas, montar, y las llamadas.

pub mod banderas;
pub mod candados;
pub mod llamadas;
pub mod memoria_temporal;
pub mod montajes;
pub mod reales;
pub mod rutas;
pub mod virtuales;

pub use llamadas::atender;
