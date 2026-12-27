//! Un conector de la máquina y por dónde se habla con su monitor: el canal AUX
//! y el par de pines GMBUS los mueve `intel-pantalla`.

use controlador::familias::video::TipoConector;
use intel_pantalla::aux::{self, CanalAux, RelojAux};
use intel_pantalla::gmbus::{GMBUS0_PCH, Gmbus};
use pantalla::canal_aux::{Aux, DdcPorAux};
use pantalla::ddc::Ddc;

use crate::mmio::Mmio;

#[derive(Clone, Copy, Debug)]
pub struct Enchufe {
    /// El DDI: 0 es A.
    pub puerto: u8,
    pub tipo: TipoConector,
    /// El canal AUX, en DisplayPort y eDP.
    pub canal_aux: Option<u8>,
    /// El par de pines del GMBUS, en HDMI y DVI.
    pub par_gmbus: Option<u8>,
    /// Lo enchufado llega por un túnel de Thunderbolt.
    pub tbt: bool,
}

impl Enchufe {
    pub fn es_dp(&self) -> bool {
        matches!(self.tipo, TipoConector::DisplayPort | TipoConector::Edp | TipoConector::UsbC)
    }

    /// Hace `f` con el canal AUX del conector, si tiene.
    pub fn con_aux<T>(&self, m: &Mmio, f: impl FnOnce(&mut dyn Aux) -> T) -> Option<T> {
        let canal = self.canal_aux?;
        let mut c = CanalAux { regs: m.registros(), ctl: aux::ctl_ddi(canal), reloj: RelojAux::Sincronia { tbt: self.tbt } };
        Some(f(&mut c))
    }

    /// Hace `f` con el I²C del monitor: por el canal AUX si la señal es
    /// DisplayPort, o por el GMBUS.
    pub fn con_ddc<T>(&self, m: &Mmio, f: impl FnOnce(&mut dyn Ddc) -> T) -> Option<T> {
        match self.par_gmbus {
            Some(par) if !self.es_dp() => {
                let mut g = Gmbus { regs: m.registros(), base: GMBUS0_PCH, par, gpio: None };
                Some(f(&mut g))
            }
            _ => self.con_aux(m, |a| f(&mut DdcPorAux(a))),
        }
    }
}
