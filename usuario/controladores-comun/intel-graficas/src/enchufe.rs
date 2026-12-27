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
    /// Versión de la pantalla: desde la 14 los canales AUX cambian de lugar.
    pub pantalla: u32,
}

/// El canal tiene que pedir su energía (desde Meteor Lake) y la confirma.
const AUX_PEDIDO: u32 = 1 << 19;
const AUX_CON_ENERGIA: u32 = 1 << 18;

impl Enchufe {
    pub fn es_dp(&self) -> bool {
        matches!(self.tipo, TipoConector::DisplayPort | TipoConector::Edp | TipoConector::UsbC)
    }

    /// Hace `f` con el canal AUX del conector, si tiene.
    pub fn con_aux<T>(&self, m: &Mmio, f: impl FnOnce(&mut dyn Aux) -> T) -> Option<T> {
        let canal = self.canal_aux?;
        let ctl = if self.pantalla >= 14 { self.canal_pica(m, canal) } else { aux::ctl_ddi(canal) };
        let mut c = CanalAux { regs: m.registros(), ctl, reloj: RelojAux::Sincronia { tbt: self.tbt } };
        Some(f(&mut c))
    }

    /// Desde Meteor Lake: los canales USB-C (3 en adelante) están aparte, y
    /// desde Lunar Lake también A y B, detrás del último USB-C. Se pide la
    /// energía del canal antes de usarlo.
    fn canal_pica(&self, m: &Mmio, canal: u8) -> usize {
        let i = u32::from(canal);
        let i = if self.pantalla >= 20 && i < 3 { 7 + i } else { i };
        let ctl = if i < 3 { 0x6_4010 + i * 0x100 } else { 0x16_f210 + (i - 3) * 0x200 };
        if m.leer(ctl) & AUX_CON_ENERGIA == 0 {
            m.cambiar(ctl, 0, AUX_PEDIDO);
            // Si no llega, la transacción falla y lo dice.
            let _ = m.esperar("el canal AUX sin energía", ctl, AUX_CON_ENERGIA, AUX_CON_ENERGIA, 2_000);
        }
        ctl as usize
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
