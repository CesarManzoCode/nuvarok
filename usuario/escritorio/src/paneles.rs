//! Los paneles del escritorio, por el nombre con que se piden desde fuera: el
//! lanzador y el menú de salida (`lanzador`) y los avisos (`avisos`). Cada uno
//! se arma como árbol de cajas y se muestra en su capa.

pub use crate::avisos::{Avisos, DURA_AVISO_NS};
pub use crate::lanzador::{Entrada, GolpeMenu, Menu};
