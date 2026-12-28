//! Las interrupciones de la gráfica: cada bloque deja una entrada de 16 bytes
//! en un anillo en memoria del sistema y después avisa por MSI o por la línea.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Fallo;

use crate::chip::Familia;
use crate::memoria::{Bloque, Gmc};
use crate::mmio::Mmio;
use crate::reg;

const ANILLO: u32 = 64 << 10;
const ENTRADA: u32 = 16;
/// Donde el anillo escribe hasta dónde llegó: en la página de detrás.
const ESCRITO: usize = ANILLO as usize;

/// `IH_RB_CNTL`.
const RB_ENABLE: u32 = 1;
const WRITEBACK: u32 = 1 << 8;
const OVERFLOW_ENABLE: u32 = 1 << 16;
const ENABLE_INTR_VI: u32 = 1 << 17;
const REARM_VI: u32 = 1 << 21;
const OVERFLOW_CLEAR: u32 = 1 << 31;
/// `IH_CNTL` de Southern y Sea Islands.
const ENABLE_INTR: u32 = 1;
const REARM: u32 = 1 << 4;
const MC_WRREQ_CREDIT: u32 = 15;
const MC_WR_CLEAN_CNT: u32 = 20;

pub struct Entrada {
    /// Quién avisa.
    pub fuente: u32,
    pub dato: u32,
}

pub struct Ih {
    bloque: Bloque,
    base: u32,
    vi: bool,
    leido: u32,
    /// Veces que se llenó el anillo.
    pub perdidas: u32,
}

impl Ih {
    pub fn nuevo(gmc: &mut Gmc, familia: Familia) -> Result<Ih, Fallo> {
        let vi = familia == Familia::Vi;
        Ok(Ih {
            bloque: gmc.reservar_sistema(u64::from(ANILLO) + 4096)?,
            base: if vi { reg::IH_VI } else { reg::IH_SI },
            vi,
            leido: 0,
            perdidas: 0,
        })
    }

    pub fn apagar(&mut self, mmio: &Mmio) {
        let b = self.base;
        mmio.cambiar(b + reg::IH_RB_CNTL, RB_ENABLE | if self.vi { ENABLE_INTR_VI } else { 0 }, 0);
        if !self.vi {
            mmio.cambiar(b + reg::IH_CNTL, ENABLE_INTR, 0);
        }
        mmio.escribir(b + reg::IH_RB_RPTR, 0);
        mmio.escribir(b + reg::IH_RB_WPTR, 0);
        self.leido = 0;
    }

    /// Deja el anillo andando. `perdida` es la página de relleno para las
    /// lecturas del bloque; `msi` pide que cada aviso se vuelva a armar.
    pub fn encender(&mut self, mmio: &Mmio, perdida: u64, msi: bool) -> Result<(), Fallo> {
        self.apagar(mmio);
        let b = self.base;
        if let Some(t) = self.bloque.tramos() {
            t.escribir::<u32>(ESCRITO, 0);
        }
        mmio.escribir(reg::INTERRUPT_CNTL2, (perdida >> 8) as u32);
        // Sin lectura de relleno propia ni pedidos que no miren la caché.
        mmio.cambiar(reg::INTERRUPT_CNTL, 1 | 1 << 3, 0);
        let escrito = self.bloque.direccion + ESCRITO as u64;
        mmio.escribir(b + reg::IH_RB_BASE, (self.bloque.direccion >> 8) as u32);
        let tamano = (ANILLO / 4).trailing_zeros() << 1;
        let mut control = OVERFLOW_CLEAR | tamano | WRITEBACK;
        control |= if self.vi {
            if msi { REARM_VI } else { 0 }
        } else {
            OVERFLOW_ENABLE
        };
        mmio.escribir(b + reg::IH_RB_WPTR_ADDR_LO, escrito as u32);
        mmio.escribir(b + reg::IH_RB_WPTR_ADDR_HI, (escrito >> 32) as u32 & 0xff);
        mmio.escribir(b + reg::IH_RB_CNTL, control);
        mmio.escribir(b + reg::IH_RB_RPTR, 0);
        mmio.escribir(b + reg::IH_RB_WPTR, 0);
        if self.vi {
            mmio.cambiar(b + reg::IH_RB_CNTL, 0, RB_ENABLE | ENABLE_INTR_VI);
        } else {
            let rearmar = if msi { REARM } else { 0 };
            mmio.escribir(b + reg::IH_CNTL, 0x10 << MC_WRREQ_CREDIT | 0x10 << MC_WR_CLEAN_CNT | rearmar);
            mmio.cambiar(b + reg::IH_CNTL, 0, ENABLE_INTR);
            mmio.cambiar(b + reg::IH_RB_CNTL, 0, RB_ENABLE);
        }
        if mmio.leer(b + reg::IH_RB_CNTL) & RB_ENABLE == 0 {
            return Err(Fallo::protocolo(format!(
                "el anillo de interrupciones no quedó encendido (IH_RB_CNTL = {:#010x})",
                mmio.leer(b + reg::IH_RB_CNTL)
            )));
        }
        Ok(())
    }

    /// Las entradas que llegaron desde la última vez.
    pub fn recoger(&mut self, mmio: &Mmio) -> Vec<Entrada> {
        let mut salida = Vec::new();
        let Some(t) = self.bloque.tramos() else { return salida };
        let mascara = ANILLO - 1;
        let mut escrito = t.leer32(ESCRITO);
        if escrito & 1 != 0 {
            // Se llenó: sigue la más vieja que queda.
            self.perdidas = self.perdidas.saturating_add(1);
            escrito &= !1;
            self.leido = escrito.wrapping_add(ENTRADA) & mascara;
            mmio.cambiar(self.base + reg::IH_RB_CNTL, 0, OVERFLOW_CLEAR);
            mmio.cambiar(self.base + reg::IH_RB_CNTL, OVERFLOW_CLEAR, 0);
        }
        controlador::pci::dma::recoger();
        escrito &= mascara & !(ENTRADA - 1);
        while self.leido != escrito && salida.len() < (ANILLO / ENTRADA) as usize {
            let en = self.leido as usize;
            salida.push(Entrada { fuente: t.leer32(en) & 0xff, dato: t.leer32(en + 4) & 0x0fff_ffff });
            self.leido = self.leido.wrapping_add(ENTRADA) & mascara;
        }
        mmio.escribir(self.base + reg::IH_RB_RPTR, self.leido);
        salida
    }
}
