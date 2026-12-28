//! El bloque entero: encendido, reinicio, apagado y los registros.

use alloc::format;
use alloc::sync::Arc;

use biblioteca::Aparato;
use controlador::pci::{Capacidades, Registros};
use controlador::{Con, Fallo, espera};

use crate::chip::{Chip, Familia};
use crate::registros::*;

/// Lo que se espera a cada paso del encendido y del reinicio.
const PLAZO_US: u64 = 20_000;
/// El BAR tiene que llegar hasta los registros de trabajo.
const BAR_MINIMO: usize = 0x1_1000;

pub struct Acp {
    pub regs: Arc<Registros>,
    aparato: Aparato,
    pub chip: Chip,
    pub encendido: bool,
}

impl Acp {
    pub fn abrir(aparato: Aparato, revision: u8) -> Result<Acp, Fallo> {
        let chip = Chip::de(revision).ok_or_else(|| {
            Fallo::no_soportado(&if (0x7d..=0x7e).contains(&revision) {
                format!("ACP de revisión {:#04x}: solo se maneja por su DSP, y no hay descripción publicada de esa revisión", revision)
            } else {
                format!("ACP de revisión {:#04x}: no se conoce", revision)
            })
        })?;
        Capacidades::de(&aparato).despertar().con("poner el ACP en D0")?;
        let regs = Arc::new(Registros::bar(&aparato, 0, BAR_MINIMO)?);
        Ok(Acp { regs, aparato, chip, encendido: false })
    }

    /// Enciende el dominio, reinicia el bloque y deja el bus maestro puesto. No
    /// habilita interrupciones: las posiciones se miran por tiempo.
    pub fn encender(&mut self) -> Result<(), Fallo> {
        let c = self.chip;
        let r = &self.regs;
        if r.ausente(c.pgfsm_estado) {
            return Err(Fallo::ausente("ACP_PGFSM_STATUS = 0xffffffff"));
        }
        if r.leer32(c.pgfsm_estado) & c.pgfsm_mascara != 0 {
            r.escribir32(c.pgfsm_control, c.pgfsm_encender);
            espera::bits("encender el ACP (ACP_PGFSM_STATUS)", PLAZO_US, c.pgfsm_mascara, 0, || r.leer32(c.pgfsm_estado))?;
        }
        if c.familia != Familia::Raven {
            r.escribir32(CONTROL, 1);
        }
        self.reiniciar()?;
        let r = &self.regs;
        if let Some(clkmux) = c.clkmux {
            r.escribir32(clkmux, 0x3);
        }
        if matches!(c.familia, Familia::Acp63 | Familia::Acp70) {
            r.escribir32(ZSC_DSP_CTRL, 0);
        }
        if c.familia == Familia::Acp70 {
            r.escribir32(PME_EN, 1);
        }
        r.escribir32(c.irq, 0);
        self.aparato.bus_maestro(true).con("encender el bus maestro del ACP")?;
        self.encendido = true;
        Ok(())
    }

    fn reiniciar(&self) -> Result<(), Fallo> {
        let r = &self.regs;
        r.escribir32(SOFT_RESET, 1);
        espera::exigir("reinicio del ACP (ACP_SOFT_RESET no marca hecho)", PLAZO_US, || {
            r.leer32(SOFT_RESET) & SOFT_RESET_HECHO != 0
        })?;
        r.escribir32(SOFT_RESET, 0);
        espera::bits("salir del reinicio del ACP", PLAZO_US, u32::MAX, 0, || r.leer32(SOFT_RESET))?;
        Ok(())
    }

    /// Sin DMA ni interrupciones, con el bloque en reinicio y sin relojes.
    pub fn apagar(&mut self) -> Result<(), Fallo> {
        self.encendido = false;
        let c = self.chip;
        if self.regs.ausente(c.pgfsm_estado) {
            return Ok(());
        }
        // Estado: todo lo pendiente se borra escribiéndolo.
        let estados: &[usize] = if c.irq == 0x1a00 { &[0x0c, 0x10] } else { &[0x08] };
        for d in estados {
            self.regs.escribir32(c.irq + d, u32::MAX);
        }
        self.regs.escribir32(c.irq, 0);
        let reinicio = self.reiniciar();
        let r = &self.regs;
        if let Some(clkmux) = c.clkmux {
            r.escribir32(clkmux, 0);
        }
        match c.familia {
            Familia::Acp63 => {
                r.escribir32(CONTROL, 0);
                r.escribir32(ZSC_DSP_CTRL, 1);
            }
            Familia::Acp70 => r.escribir32(ZSC_DSP_CTRL, 1),
            Familia::Raven => {}
            _ => r.escribir32(CONTROL, 0),
        }
        let bus = self.aparato.bus_maestro(false).con("apagar el bus maestro del ACP");
        reinicio.and(bus)
    }

    pub fn patillas(&self) -> u32 {
        self.regs.leer32(self.chip.patillas)
    }

    pub fn aparato(&self) -> &Aparato {
        &self.aparato
    }

    /// Un contador de 64 bits en dos registros que no se leen a la vez.
    pub fn posicion(&self, alta: usize, baja: usize) -> u64 {
        let mut arriba = self.regs.leer32(alta);
        loop {
            let abajo = self.regs.leer32(baja);
            let otra = self.regs.leer32(alta);
            if otra == arriba {
                return u64::from(arriba) << 32 | u64::from(abajo);
            }
            arriba = otra;
        }
    }
}
