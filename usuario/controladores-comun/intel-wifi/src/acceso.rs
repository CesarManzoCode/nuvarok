//! Cómo se llega a lo de adentro del chip. Los registros del BAR contestan
//! siempre; los periféricos y la memoria interna, solo con el chip despierto.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::{Causa, Fallo};

use crate::chip::Familia;
use crate::reg::*;
use crate::transporte::Transporte;

/// Lo que contesta la ventana cuando el periférico está apagado.
pub fn es_basura(v: u32) -> bool {
    v & !0xf == 0xa5a5_a5a0 || v & !0xf == 0x5a5a_5a50
}

impl Transporte {
    /// Despierta al chip y no lo deja dormir hasta `soltar`. Se cuentan: solo la
    /// primera vez toca el aparato.
    pub fn tomar(&mut self) -> Result<(), Fallo> {
        if self.ausente {
            return Err(Fallo::ausente("wifi Intel"));
        }
        if self.tomas > 0 {
            self.tomas += 1;
            return Ok(());
        }
        let (pedir, mascara, esperado) = if self.mac.familia >= Familia::Bz {
            (GP_BZ_ACCESS_REQ, GP_BZ_MAC_STATUS, GP_BZ_MAC_STATUS)
        } else {
            (GP_ACCESS_REQ, GP_CLOCK_READY | GP_GOING_TO_SLEEP, GP_CLOCK_READY)
        };
        self.r.cambiar32(GP_CNTRL, 0, pedir);
        if self.mac.familia >= Familia::S8000 {
            espera::pausa_us(2);
        }
        if espera::hasta(15_000, || self.r.leer32(GP_CNTRL) & mascara == esperado) {
            self.tomas = 1;
            return Ok(());
        }
        let control = self.r.leer32(GP_CNTRL);
        if control == u32::MAX {
            self.ausente = true;
            return Err(Fallo::ausente("despertar el wifi Intel"));
        }
        // Que el firmware se detenga y deje dicho dónde estaba.
        self.r.escribir32(RESET, RESET_NMI);
        self.caido = true;
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("el chip no despierta: GP_CNTRL vale {:#010x}", control)))
    }

    pub fn soltar(&mut self) {
        self.tomas = self.tomas.saturating_sub(1);
        if self.tomas == 0 && !self.ausente {
            let pedido = if self.mac.familia >= Familia::Bz { GP_BZ_ACCESS_REQ } else { GP_ACCESS_REQ };
            self.r.cambiar32(GP_CNTRL, pedido, 0);
        }
    }

    pub fn con_nic<T>(&mut self, hacer: impl FnOnce(&mut Transporte) -> T) -> Result<T, Fallo> {
        self.tomar()?;
        let salida = hacer(self);
        self.soltar();
        Ok(salida)
    }

    fn direccion_prph(&self, d: u32) -> u32 {
        let mascara = if self.mac.familia >= Familia::Ax210 { 0x00ff_ffff } else { 0x000f_ffff };
        d & mascara | 3 << 24
    }

    /// Lee un periférico. Quien llama tiene despierto al chip (`con_nic`).
    pub fn prph(&self, d: u32) -> u32 {
        self.r.escribir32(HBUS_PRPH_RADDR, self.direccion_prph(d));
        self.r.leer32(HBUS_PRPH_RDAT)
    }

    pub fn poner_prph(&self, d: u32, valor: u32) {
        self.r.escribir32(HBUS_PRPH_WADDR, self.direccion_prph(d));
        self.r.escribir32(HBUS_PRPH_WDAT, valor);
    }

    pub fn cambiar_prph(&self, d: u32, quitar: u32, poner: u32) {
        let v = self.prph(d);
        self.poner_prph(d, v & !quitar | poner);
    }

    /// Un periférico del UMAC, que desde AX210 está corrido.
    pub fn umac(&self, d: u32) -> u32 {
        self.prph(d.wrapping_add(self.mac.umac()))
    }

    pub fn poner_umac(&self, d: u32, valor: u32) {
        self.poner_prph(d.wrapping_add(self.mac.umac()), valor);
    }

    /// Una sola lectura de periférico, despertando al chip.
    pub fn leer_prph(&mut self, d: u32) -> Result<u32, Fallo> {
        self.con_nic(|t| t.prph(d))
    }

    pub fn leer_umac(&mut self, d: u32) -> Result<u32, Fallo> {
        self.con_nic(|t| t.umac(d))
    }

    pub fn escribir_prph(&mut self, d: u32, valor: u32) -> Result<(), Fallo> {
        self.con_nic(|t| t.poner_prph(d, valor))
    }

    pub fn escribir_umac(&mut self, d: u32, valor: u32) -> Result<(), Fallo> {
        self.con_nic(|t| t.poner_umac(d, valor))
    }

    pub fn modificar_prph(&mut self, d: u32, quitar: u32, poner: u32) -> Result<(), Fallo> {
        self.con_nic(|t| t.cambiar_prph(d, quitar, poner))
    }

    /// Lee la memoria interna, de a 32 bits.
    pub fn leer_memoria(&mut self, desde: u32, palabras: usize) -> Result<Vec<u32>, Fallo> {
        let leido = self.con_nic(|t| {
            t.r.escribir32(HBUS_MEM_RADDR, desde);
            let mut v = Vec::with_capacity(palabras);
            let mut malas = 0;
            for _ in 0..palabras {
                let p = t.r.leer32(HBUS_MEM_RDAT);
                malas = if es_basura(p) { malas + 1 } else { 0 };
                if malas == 5 {
                    return None;
                }
                v.push(p);
            }
            Some(v)
        })?;
        leido.ok_or_else(|| Fallo::protocolo(format!("la memoria del chip en {:#x} no se puede leer: está apagada", desde)))
    }

    pub fn escribir_memoria(&mut self, desde: u32, valores: &[u32]) -> Result<(), Fallo> {
        self.con_nic(|t| {
            t.r.escribir32(HBUS_MEM_WADDR, desde);
            for v in valores {
                t.r.escribir32(HBUS_MEM_WDAT, *v);
            }
        })
    }

    /// Detiene al firmware con una interrupción no enmascarable.
    pub fn forzar_nmi(&mut self) -> Result<(), Fallo> {
        match self.mac.familia {
            f if f < Familia::S9000 => {
                self.escribir_prph(DEVICE_SET_NMI, DEVICE_SET_NMI_DRV)?;
                espera::pausa_ms(1);
                Ok(())
            }
            f if f < Familia::Ax210 => self.escribir_umac(UREG_NIC_NMI, NIC_NMI_DRIVER),
            Familia::Ax210 => self.escribir_umac(UREG_DOORBELL, DOORBELL_NMI),
            _ => {
                self.r.escribir32(DOORBELL_VECTOR, DOORBELL_NMI);
                Ok(())
            }
        }
    }
}
