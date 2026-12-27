//! El control de flujo de enlace (tramas de pausa): se pide en los dos
//! sentidos, como hace un Linux, y se queda con lo que acuerden los dos
//! extremos cuando el medio lo negocia.

use crate::chip::{Generacion, Ixgbe};
use crate::enlace::Medio;

const FCTRL: usize = 0x5080;
const FCTRL_RFCE: u32 = 0x8000;
const FCTRL_RPFCE: u32 = 0x4000;
const FCTRL_DPF: u32 = 0x2000;
const RMCS: usize = 0x3d00;
const MFLCN: usize = 0x4294;
const MFLCN_DPF: u32 = 0x2;
const MFLCN_RFCE: u32 = 0x8;
const MFLCN_RPFCE: u32 = 0xff4;
const FCCFG: usize = 0x3d00;
const TFCE: u32 = 0x8;
const TFCE_PRIORIDAD: u32 = 0x10;
const FCTTV: usize = 0x3200;
const FCRTV: usize = 0x32a0;
const RXPBSIZE: usize = 0x3c00;
const PCS1GANA: usize = 0x4218;
const PCS1GANLP: usize = 0x421c;
const PCS1GLSTA: usize = 0x420c;
const AUTOC: usize = 0x42a0;
const LINKS: usize = 0x42a4;
const ANLP1: usize = 0x42b0;
const LINKS2: usize = 0x4324;

/// Marcas en KiB del búfer de recepción y tiempo de pausa.
const ALTA: u32 = 0x80;
const BAJA: u32 = 0x40;
const PAUSA: u32 = 0x680;

/// Qué se hace con las pausas: (se obedecen, se envían).
fn acordar(propio: (bool, bool), otro: (bool, bool)) -> (bool, bool) {
    let ((mi_sim, mi_asim), (su_sim, su_asim)) = (propio, otro);
    if mi_sim && su_sim {
        (true, true)
    } else if mi_sim && mi_asim && su_asim {
        (true, false)
    } else if mi_asim && su_sim && su_asim {
        (false, true)
    } else {
        (false, false)
    }
}

impl Ixgbe {
    /// Anuncia las dos pausas donde el MAC o el PHY las negocian.
    pub(crate) fn anunciar_pausas(&self) {
        let r = &self.regs;
        if self.gen_ < Generacion::X540 {
            r.cambiar32(PCS1GANA, 0, 0x180);
            if self.enlace.medio == Medio::Placa {
                // SYM y ASM en AUTOC, y negociar de nuevo.
                r.cambiar32(AUTOC, 0, 0x3000_0000 | 0x1000);
            }
        }
        if self.enlace.medio == Medio::Cobre {
            self.enlace.anunciar_pausas_cobre(r);
        }
    }

    /// Lo que anuncian los dos extremos, si la negociación llegó a hacerse.
    fn pausas_negociadas(&self, velocidad: u32) -> Option<(bool, bool)> {
        let r = &self.regs;
        let par = |x: u32, sim: u32, asim: u32| (x & sim != 0, x & asim != 0);
        match self.enlace.medio {
            Medio::Fibra if velocidad == 1000 => {
                let estado = r.leer32(PCS1GLSTA);
                if estado & 0x1_0000 == 0 || estado & 0x4_0000 != 0 {
                    return None;
                }
                let (mio, suyo) = (r.leer32(PCS1GANA), r.leer32(PCS1GANLP));
                (mio != 0 && suyo != 0).then(|| acordar(par(mio, 0x80, 0x100), par(suyo, 0x80, 0x100)))
            }
            Medio::Placa if self.gen_ < Generacion::X540 => {
                if r.leer32(LINKS) & 0x8000_0000 == 0
                    || (self.gen_ == Generacion::E82599 && r.leer32(LINKS2) & 0x40 == 0)
                {
                    return None;
                }
                let (mio, suyo) = (r.leer32(AUTOC), r.leer32(ANLP1));
                Some(acordar(par(mio, 0x1000_0000, 0x2000_0000), par(suyo, 0x400, 0x800)))
            }
            Medio::Cobre => {
                let (mio, suyo) = self.enlace.pausas_cobre(r)?;
                Some(acordar(par(mio, 0x400, 0x800), par(suyo, 0x400, 0x800)))
            }
            _ => None,
        }
    }

    /// Programa las pausas para el enlace que se acaba de establecer.
    pub(crate) fn control_de_flujo(&self, velocidad: u32) {
        let r = &self.regs;
        let (mut obedecer, enviar) = self.pausas_negociadas(velocidad).unwrap_or((true, true));
        if self.gen_ == Generacion::E82598 {
            // Errata del 82598: obedecer pausas a 1G provoca reinicios.
            if velocidad == 1000 {
                obedecer = false;
            }
            let x = r.leer32(FCTRL) & !(FCTRL_RFCE | FCTRL_RPFCE);
            r.escribir32(FCTRL, x | FCTRL_DPF | if obedecer { FCTRL_RFCE } else { 0 });
            r.cambiar32(RMCS, TFCE | TFCE_PRIORIDAD, if enviar { TFCE } else { 0 });
        } else {
            let x = r.leer32(MFLCN) & !(MFLCN_RPFCE | MFLCN_RFCE);
            r.escribir32(MFLCN, x | MFLCN_DPF | if obedecer { MFLCN_RFCE } else { 0 });
            r.cambiar32(FCCFG, TFCE | TFCE_PRIORIDAD, if enviar { TFCE } else { 0 });
        }
        for i in 0..8usize {
            // En el 82598 las marcas van de 8 en 8 bytes.
            let paso = if self.gen_ == Generacion::E82598 { 8 } else { 4 };
            let (baja, alta) = (0x3220 + i * paso, 0x3260 + i * paso);
            if enviar {
                r.escribir32(baja, BAJA << 10 | 0x8000_0000);
                r.escribir32(alta, ALTA << 10 | 0x8000_0000);
            } else {
                r.escribir32(baja, 0);
                // Sin pausas, la marca alta queda a 24 KiB del final del búfer
                // para que el envío no se atasque.
                let libre = if self.gen_ == Generacion::E82598 { 0 } else { r.leer32(RXPBSIZE + i * 4).saturating_sub(24576) };
                r.escribir32(alta, libre);
            }
        }
        for i in 0..4usize {
            r.escribir32(FCTTV + i * 4, PAUSA * 0x0001_0001);
        }
        r.escribir32(FCRTV, PAUSA / 2);
    }
}
