//! Un conector de la máquina y por dónde se habla con su monitor.

use alloc::boxed::Box;

use controlador::familias::video::TipoConector;
use pantalla::canal_aux::{Aux, DdcPorAux};
use pantalla::ddc::Ddc;

pub struct Enchufe {
    /// El DDI: 0 es A.
    pub puerto: u8,
    pub tipo: TipoConector,
    /// GMBUS u otro I²C, en HDMI y DVI.
    pub ddc: Option<Box<dyn Ddc + Send>>,
    /// El canal AUX, en DisplayPort y eDP.
    pub aux: Option<Box<dyn Aux + Send>>,
}

impl Enchufe {
    pub fn es_dp(&self) -> bool {
        matches!(self.tipo, TipoConector::DisplayPort | TipoConector::Edp | TipoConector::UsbC)
    }

    /// Hace `f` con el I²C del monitor, venga por donde venga.
    pub fn con_ddc<T>(&mut self, f: impl FnOnce(&mut dyn Ddc) -> T) -> Option<T> {
        if let Some(d) = self.ddc.as_mut() {
            return Some(f(&mut **d));
        }
        let aux = self.aux.as_mut()?;
        Some(f(&mut DdcPorAux(&mut **aux)))
    }
}
