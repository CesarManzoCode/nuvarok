//! Los registros (BAR 0): despertar el motor para tocar los suyos
//! (forcewake), el buzón del PCU (pcode) y las esperas. La mitad alta del BAR
//! es la tabla de la GGTT.

use alloc::format;
use core::cell::Cell;

use controlador::espera;
use controlador::fallo::Fallo;
use controlador::pci::Registros;

use crate::chip::{Chip, Familia};

/// Dónde empieza la tabla de la GGTT dentro del BAR 0.
pub const GGTT_EN_BAR0: usize = 8 << 20;

const FW_RENDER: usize = 0xa278;
const FW_RENDER_ACK: usize = 0xd84;
const FW_GT: usize = 0xa188;
const FW_GT_ACK: usize = 0x130044;
const FW_GT_ACK_MTL: usize = 0xdfc;
const FW_KERNEL: u32 = 1;

const PCODE_BUZON: usize = 0x138124;
const PCODE_DATO: usize = 0x138128;
const PCODE_DATO1: usize = 0x13812c;
const PCODE_LISTO: u32 = 1 << 31;

pub struct Mmio {
    r: Registros,
    ack_gt: usize,
    /// Cuántos usan el motor despierto ahora.
    despiertos: Cell<u32>,
    /// Lo mismo del GT de video, donde lo hay aparte.
    despiertos_medios: Cell<u32>,
    /// 15015404425: en Lunar Lake y Panther Lake una lectura puede adelantar a
    /// las escrituras de antes; cuatro escrituras sin efecto las empujan.
    empujar: bool,
}

/// Un registro que no hace nada.
const SIN_EFECTO: usize = 0x130030;

/// Cuánto se corren los registros de los motores en el GT de video de Meteor
/// Lake en adelante.
pub const CORRE_MEDIOS: u32 = 0x38_0000;

/// El valor de un registro con máscara: los bits altos dicen cuáles cambian.
pub const fn con_mascara(bits: u32) -> u32 {
    bits << 16 | bits
}

pub const fn sin_mascara(bits: u32) -> u32 {
    bits << 16
}

impl Mmio {
    pub fn nuevo(r: Registros, chip: &Chip) -> Mmio {
        let ack_gt = if chip.graficos >= 1270 { FW_GT_ACK_MTL } else { FW_GT_ACK };
        Mmio { r, ack_gt, despiertos: Cell::new(0), despiertos_medios: Cell::new(0), empujar: matches!(chip.familia, Familia::LunarLake | Familia::PantherLake) }
    }

    /// Para lo que se maneja con sus propios accesos (GMBUS, AUX). Los de la
    /// pantalla no necesitan despertar al motor.
    pub fn registros(&self) -> &Registros {
        &self.r
    }

    fn empujar(&self) {
        if self.empujar {
            for _ in 0..4 {
                self.r.escribir32(SIN_EFECTO, 0);
            }
        }
    }

    pub fn leer(&self, d: u32) -> u32 {
        self.empujar();
        self.r.leer32(d as usize)
    }

    pub fn escribir(&self, d: u32, v: u32) {
        self.r.escribir32(d as usize, v);
    }

    pub fn cambiar(&self, d: u32, quitar: u32, poner: u32) {
        self.empujar();
        self.r.cambiar32(d as usize, quitar, poner);
    }

    pub fn asentar(&self, d: u32) {
        self.empujar();
        self.r.asentar(d as usize);
    }

    pub fn leer64(&self, d: u32) -> u64 {
        self.empujar();
        self.r.leer64_partido(d as usize)
    }

    /// Entradas de la GGTT que caben en la mitad alta del BAR.
    pub fn entradas_ggtt(&self) -> usize {
        self.r.largo().saturating_sub(GGTT_EN_BAR0) / 8
    }

    pub fn leer_pte(&self, entrada: usize) -> u64 {
        self.r.leer64(GGTT_EN_BAR0 + entrada * 8)
    }

    pub fn escribir_pte(&self, entrada: usize, valor: u64) {
        self.r.escribir64(GGTT_EN_BAR0 + entrada * 8, valor);
    }

    /// El aparato ya no contesta: un registro de control de la pantalla que
    /// nunca vale todo unos, lo vale.
    pub fn ausente(&self) -> bool {
        self.r.ausente(0x45400) && self.r.ausente(0x42000)
    }

    /// Espera hasta que los bits `mascara` del registro `d` valgan `esperado`.
    pub fn esperar(&self, que: &str, d: u32, mascara: u32, esperado: u32, plazo_us: u64) -> Result<u32, Fallo> {
        espera::bits(&format!("{que} (registro {d:#x})"), plazo_us, mascara, esperado, || self.leer(d))
    }

    /// Despierta los motores de dibujo y copias para tocar sus registros. Cada
    /// llamada va con una `dormir`.
    pub fn despertar(&self) -> Result<(), Fallo> {
        let antes = self.despiertos.get();
        if antes == 0 {
            for (pedido, ack) in [(FW_GT, self.ack_gt), (FW_RENDER, FW_RENDER_ACK)] {
                self.escribir(pedido as u32, con_mascara(FW_KERNEL));
                self.esperar("el motor no despertó", ack as u32, FW_KERNEL, FW_KERNEL, 50_000)?;
            }
        }
        self.despiertos.set(antes.saturating_add(1));
        Ok(())
    }

    pub fn dormir(&self) {
        let antes = self.despiertos.get();
        if antes == 1 {
            for pedido in [FW_GT, FW_RENDER] {
                self.escribir(pedido as u32, sin_mascara(FW_KERNEL));
            }
        }
        self.despiertos.set(antes.saturating_sub(1));
    }

    /// Hace `f` con los motores despiertos.
    pub fn despierto<T>(&self, f: impl FnOnce() -> Result<T, Fallo>) -> Result<T, Fallo> {
        self.despertar()?;
        let salida = f();
        self.dormir();
        salida
    }

    /// Lo mismo que `despertar`, con el GT de video. Va con `dormir_medios`.
    pub fn despertar_medios(&self) -> Result<(), Fallo> {
        let antes = self.despiertos_medios.get();
        if antes == 0 {
            self.escribir(CORRE_MEDIOS + FW_GT as u32, con_mascara(FW_KERNEL));
            self.esperar("el GT de video no despertó", CORRE_MEDIOS + FW_GT_ACK_MTL as u32, FW_KERNEL, FW_KERNEL, 50_000)?;
        }
        self.despiertos_medios.set(antes.saturating_add(1));
        Ok(())
    }

    pub fn dormir_medios(&self) {
        let antes = self.despiertos_medios.get();
        if antes == 1 {
            self.escribir(CORRE_MEDIOS + FW_GT as u32, sin_mascara(FW_KERNEL));
        }
        self.despiertos_medios.set(antes.saturating_sub(1));
    }

    fn pcode(&self, orden: u32, dato: u32, dato1: u32) -> Result<u32, Fallo> {
        self.esperar("el PCU está ocupado", PCODE_BUZON as u32, PCODE_LISTO, 0, 20_000)?;
        self.escribir(PCODE_DATO as u32, dato);
        self.escribir(PCODE_DATO1 as u32, dato1);
        self.escribir(PCODE_BUZON as u32, PCODE_LISTO | orden);
        let fin = self.esperar("el PCU no contesta", PCODE_BUZON as u32, PCODE_LISTO, 0, 20_000)?;
        if fin & 0xff != 0 {
            return Err(Fallo::protocolo(format!("el PCU rechazó la orden {orden:#x} con el código {:#x}", fin & 0xff)));
        }
        Ok(self.leer(PCODE_DATO as u32))
    }

    pub fn pcode_leer(&self, orden: u32, dato: u32) -> Result<u32, Fallo> {
        self.pcode(orden, dato, 0)
    }

    pub fn pcode_escribir(&self, orden: u32, dato: u32) -> Result<(), Fallo> {
        self.pcode(orden, dato, 0).map(|_| ())
    }
}
