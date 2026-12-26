//! Nota que el chip dejó de avanzar su cola de envío.

use biblioteca::tiempo::monotonico;

/// Sin avanzar este tiempo con envíos pendientes, está colgado.
const PLAZO_NS: i64 = 5_000_000_000;

#[derive(Default)]
pub struct Vigia {
    marca: usize,
    desde: i64,
}

impl Vigia {
    /// Se llama cada tanto con los envíos pendientes y un número que cambia con
    /// cada uno terminado. `true` si hay pendientes y no cambia hace 5 s.
    pub fn colgado(&mut self, pendientes: usize, marca: usize) -> bool {
        let ahora = monotonico();
        if pendientes == 0 || marca != self.marca || self.desde == 0 {
            self.marca = marca;
            self.desde = ahora;
            return false;
        }
        if ahora.saturating_sub(self.desde) < PLAZO_NS {
            return false;
        }
        self.desde = ahora;
        true
    }

    pub fn reiniciar(&mut self) {
        self.desde = 0;
    }
}
