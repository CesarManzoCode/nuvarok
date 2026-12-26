//! El estado del enlace, lo que hay que retocar al cambiar de velocidad y la
//! negociación pedida.

use alloc::format;

use controlador::fallo::{Causa, Fallo};
use controlador::familias::red::{EstadoEnlace, Negociar};

use crate::driver::Realtek;
use crate::hw;
use crate::phy;

impl Realtek {
    fn enlace_actual(&self) -> EstadoEnlace {
        let s = self.hw.r.leer8(hw::PHY_STATUS);
        if s == 0xff || s & 0x02 == 0 {
            return EstadoEnlace::default();
        }
        let (velocidad, completo) = if self.hw.es_125() {
            phy::resuelto_multigiga(&self.hw)
        } else if s & 0x10 != 0 {
            (1000, true)
        } else if s & 0x08 != 0 {
            (100, s & 0x01 != 0)
        } else if s & 0x04 != 0 {
            (10, s & 0x01 != 0)
        } else {
            (0, false)
        };
        EstadoEnlace { arriba: true, velocidad, duplex: if completo { 2 } else { 1 } }
    }

    /// Las colas internas del MAC se ajustan a la velocidad en algunos chips.
    fn ajustar_a_velocidad(&self, velocidad: u32) {
        let h = &self.hw;
        let par = match self.hw.version.orden {
            34 | 38 => Some(match velocidad {
                1000 => (0x11, 0x05),
                100 => (0x1f, 0x05),
                _ => (0x1f, 0x3f),
            }),
            35 | 36 => Some(if velocidad == 1000 { (0x11, 0x05) } else { (0x1f, 0x3f) }),
            37 => {
                if velocidad == 10 {
                    h.eri_escribir(0x1d0, 0x3, 0x4d02);
                    h.eri_escribir(0x1dc, 0x3, 0x060a);
                } else {
                    h.eri_escribir(0x1d0, 0x3, 0);
                }
                None
            }
            _ => None,
        };
        if let Some((a, b)) = par {
            h.eri_escribir(0x1bc, 0xf, a);
            h.eri_escribir(0x1dc, 0xf, b);
            if matches!(h.version.orden, 34 | 38) {
                // Vaciar el filtro de paquetes tras el cambio.
                h.eri_cambiar(0xdc, 1, 0);
                h.eri_cambiar(0xdc, 0, 1);
            }
        }
        // El 8168h no debe entrar en reposo de baja potencia al transmitir.
        if h.version.orden == 46 {
            h.bits8(0x1b, 0x07, 0);
            h.eri_cambiar(0x1b0, 0x3, 0);
        }
    }

    /// `Some` si cambió desde la última vez.
    pub(crate) fn leer_enlace(&mut self) -> Option<EstadoEnlace> {
        let e = self.enlace_actual();
        if e == self.enlace {
            return None;
        }
        if e.arriba {
            self.ajustar_a_velocidad(e.velocidad);
        }
        self.enlace = e;
        self.diario.anotar(e.texto());
        Some(e)
    }

    pub(crate) fn cambiar_negociacion(&mut self, como: Negociar) -> Result<(), Fallo> {
        if let Negociar::Fijo(mbit, _) = como
            && !matches!(mbit, 10 | 100 | 1000 | 2500 | 5000 | 10000)
        {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} Mbit/s no es una velocidad de Ethernet de este chip", mbit)));
        }
        self.negociar = como;
        if !self.suspendido {
            phy::negociar(&self.hw, self.hw.version.admite, como);
        }
        Ok(())
    }
}
