//! Cómo se llega al chip: registros, ventana indirecta, contextos, memoria
//! compartida y los mensajes al firmware de arranque.

use alloc::format;

use biblioteca::Aparato;
use controlador::pci::Registros;
use controlador::{Fallo, espera};

use crate::regs::*;

pub struct Acceso {
    pub regs: Registros,
    pub aparato: Aparato,
    /// `MISC_ID` entero.
    pub id: u32,
    pub funcion: u32,
    pub shmem: u32,
    secuencia: u16,
    pulso: u16,
}

impl Acceso {
    pub fn nuevo(regs: Registros, aparato: Aparato) -> Acceso {
        Acceso { regs, aparato, id: 0, funcion: 0, shmem: SHMEM_FIJA, secuencia: 0, pulso: 0 }
    }

    pub fn chip(&self) -> u32 {
        self.id >> 16
    }

    pub fn es_5709(&self) -> bool {
        self.chip() == 0x5709
    }

    /// Letra de la revisión: 0 A, 1 B, 2 C.
    pub fn rev(&self) -> u32 {
        (self.id >> 12) & 0xf
    }

    /// Chip, letra y número de revisión.
    pub fn id_rev(&self) -> u32 {
        self.id & 0xffff_fff0
    }

    pub fn leer(&self, r: usize) -> u32 {
        self.regs.leer32(r)
    }

    pub fn escribir(&self, r: usize, v: u32) {
        self.regs.escribir32(r, v);
    }

    pub fn ind_leer(&self, dir: u32) -> u32 {
        self.escribir(REG_WINDOW_ADDRESS, dir);
        self.leer(REG_WINDOW)
    }

    pub fn ind_escribir(&self, dir: u32, v: u32) {
        self.escribir(REG_WINDOW_ADDRESS, dir);
        self.escribir(REG_WINDOW, v);
    }

    pub fn shm_leer(&self, d: u32) -> u32 {
        self.ind_leer(self.shmem.wrapping_add(d))
    }

    pub fn shm_escribir(&self, d: u32, v: u32) {
        self.ind_escribir(self.shmem.wrapping_add(d), v);
    }

    pub fn ctx_escribir(&self, cid: u32, d: u32, v: u32) {
        let dir = (cid << 7).wrapping_add(d);
        if self.es_5709() {
            self.escribir(CTX_CTX_DATA, v);
            self.escribir(CTX_CTX_CTRL, dir | ESCRIBIENDO);
            espera::hasta(50, || self.leer(CTX_CTX_CTRL) & ESCRIBIENDO == 0);
        } else {
            self.escribir(CTX_DATA_ADR, dir);
            self.escribir(CTX_DATA, v);
        }
    }

    /// Manda `mensaje` al firmware de arranque y espera su acuse. Con
    /// `MSG_WAIT0` no contestar no es un fallo.
    pub fn avisar_firmware(&mut self, mensaje: u32) -> Result<(), Fallo> {
        self.secuencia = self.secuencia.wrapping_add(1);
        let m = mensaje | u32::from(self.secuencia);
        self.shm_escribir(DRV_MB, m);
        let seq = u32::from(self.secuencia);
        let mut r = 0;
        let acuso = espera::hasta(1_000_000, || {
            r = self.shm_leer(FW_MB);
            r & 0xffff == seq
        });
        if mensaje & MSG_DATA == MSG_WAIT0 {
            return Ok(());
        }
        if !acuso {
            self.shm_escribir(DRV_MB, (m & !MSG_CODE) | MSG_FW_TIMEOUT);
            return Err(Fallo::plazo(&format!("el firmware de arranque al mensaje {:#010x}", m)));
        }
        if r & 0x00ff_0000 != 0 {
            return Err(Fallo::protocolo(format!("el firmware de arranque rechazó {:#010x}: {:#010x}", m, r)));
        }
        Ok(())
    }

    /// Dice al firmware que el controlador sigue vivo.
    pub fn latido(&mut self) {
        self.pulso = self.pulso.wrapping_add(1) & 0x7fff;
        self.shm_escribir(DRV_PULSE_MB, u32::from(self.pulso));
    }
}
