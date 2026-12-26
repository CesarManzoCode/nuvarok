//! Los cerrojos que reparten el PHY y la NVM entre este controlador, la otra
//! función del mismo chip y el firmware (ME, AMT, IPMI).

use alloc::format;

use controlador::{Causa, Fallo, espera};

use crate::regs::{self, Regs};

/// Cuál usa el chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cerrojo {
    Ninguno,
    /// `SWSM.SMBI` y `SWSM.SWESMBI` (82571/2/3).
    Swsm,
    /// Lo anterior para tocar `SW_FW_SYNC`, y en él la máscara del recurso
    /// (82575 en adelante, 80003).
    SwFw(u32),
    /// `EXTCNF_CTRL` bit 5: propiedad del MDIO (82574/82583 e ICH/PCH).
    Extcnf,
}

const SWSM_SMBI: u32 = 1 << 0;
const SWSM_SWESMBI: u32 = 1 << 1;
const EXTCNF_SWFLAG: u32 = 1 << 5;

/// El cerrojo tomado; se suelta al soltarlo.
pub struct Tomado<'a> {
    regs: &'a Regs,
    cual: Cerrojo,
}

fn tomar_swsm(regs: &Regs) -> Result<(), Fallo> {
    // SMBI: otro controlador. Si nadie lo suelta, quedó de un arranque anterior.
    if !espera::hasta(20_000, || regs.leer(regs::SWSM) & SWSM_SMBI == 0) {
        regs.cambiar(regs::SWSM, SWSM_SMBI, 0);
    }
    let bien = espera::hasta(20_000, || {
        regs.cambiar(regs::SWSM, 0, SWSM_SWESMBI);
        regs.leer(regs::SWSM) & SWSM_SWESMBI != 0
    });
    if !bien {
        soltar_swsm(regs);
        return Err(Fallo::plazo(&format!("tomar el semáforo del firmware (SWSM = {:#010x})", regs.leer(regs::SWSM))));
    }
    Ok(())
}

fn soltar_swsm(regs: &Regs) {
    regs.cambiar(regs::SWSM, SWSM_SMBI | SWSM_SWESMBI, 0);
}

pub fn tomar(regs: &Regs, cual: Cerrojo) -> Result<Tomado<'_>, Fallo> {
    match cual {
        Cerrojo::Ninguno => {}
        Cerrojo::Swsm => tomar_swsm(regs)?,
        Cerrojo::SwFw(mascara) => {
            // Los 16 bits bajos son del controlador y los altos del firmware.
            let ambos = mascara | (mascara << 16);
            let mut ultimo = 0;
            for _ in 0..200 {
                tomar_swsm(regs)?;
                ultimo = regs.leer(regs::SW_FW_SYNC);
                if ultimo & ambos == 0 {
                    regs.escribir(regs::SW_FW_SYNC, ultimo | mascara);
                    soltar_swsm(regs);
                    return Ok(Tomado { regs, cual });
                }
                soltar_swsm(regs);
                espera::pausa_ms(5);
            }
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el firmware no soltó el recurso {:#x}: SW_FW_SYNC = {:#010x}", mascara, ultimo)));
        }
        Cerrojo::Extcnf => {
            let libre = espera::hasta(100_000, || regs.leer(regs::EXTCNF_CTRL) & EXTCNF_SWFLAG == 0);
            let mio = libre
                && espera::hasta(1_000_000, || {
                    regs.cambiar(regs::EXTCNF_CTRL, 0, EXTCNF_SWFLAG);
                    regs.leer(regs::EXTCNF_CTRL) & EXTCNF_SWFLAG != 0
                });
            if !mio {
                regs.cambiar(regs::EXTCNF_CTRL, EXTCNF_SWFLAG, 0);
                return Err(Fallo::plazo(&format!("tomar el MDIO al firmware (EXTCNF_CTRL = {:#010x})", regs.leer(regs::EXTCNF_CTRL))));
            }
        }
    }
    Ok(Tomado { regs, cual })
}

impl Drop for Tomado<'_> {
    fn drop(&mut self) {
        match self.cual {
            Cerrojo::Ninguno => {}
            Cerrojo::Swsm => soltar_swsm(self.regs),
            Cerrojo::SwFw(mascara) => {
                // Aunque el semáforo no se deje tomar, el recurso se suelta.
                let tomado = tomar_swsm(self.regs).is_ok();
                self.regs.cambiar(regs::SW_FW_SYNC, mascara, 0);
                if tomado {
                    soltar_swsm(self.regs);
                }
            }
            Cerrojo::Extcnf => self.regs.cambiar(regs::EXTCNF_CTRL, EXTCNF_SWFLAG, 0),
        }
    }
}
