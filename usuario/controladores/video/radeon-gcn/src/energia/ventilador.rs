//! El ventilador de una tarjeta. Mientras está fresca lo lleva el aparato como
//! lo dejó el BIOS; al calentarse se aplica la curva de la placa con su
//! histéresis, y al enfriarse se devuelve.

use alloc::format;

use controlador::{Causa, Fallo};

use super::powerplay::Curva;
use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

/// `CG_FDO_CTRL0`: en el BAR en Southern Islands y por el SMC después.
const CTRL0_SI: u32 = 0x1d5;
const CTRL0_SMC: u32 = 0xc030_0064;
const CICLO_FIJO: u32 = 0xff;
const MODO: u32 = 7 << 11;
const MODO_FIJO: u32 = 1 << 11;
const TEMPERATURA_MINIMA: u32 = 0xff;
const TODO: u32 = 10_000;

pub struct Ventilador {
    smc: bool,
    curva: Curva,
    /// `CG_FDO_CTRL2` de antes de tomar el ventilador.
    antes: Option<u32>,
    /// Ciclo puesto, en centésimas de por ciento, y a qué temperatura.
    ciclo: u32,
    a: u32,
}

impl Ventilador {
    pub fn nuevo(chip: Chip, curva: Curva) -> Option<Ventilador> {
        (!chip.integrada()).then_some(Ventilador {
            smc: chip.familia() != Familia::Si,
            curva,
            antes: None,
            ciclo: 0,
            a: 0,
        })
    }

    fn leer(&self, mmio: &Mmio, n: u32) -> u32 {
        if self.smc { mmio.leer_smc(CTRL0_SMC + 4 * n) } else { mmio.leer(CTRL0_SI + n) }
    }

    fn escribir(&self, mmio: &Mmio, n: u32, v: u32) {
        if self.smc {
            mmio.escribir_smc(CTRL0_SMC + 4 * n, v);
        } else {
            mmio.escribir(CTRL0_SI + n, v);
        }
    }

    /// El ciclo que la curva pide a `t` centésimas de grado.
    fn pedido(&self, t: u32) -> u32 {
        let c = &self.curva;
        let entre = |t0: u32, t1: u32, d0: u32, d1: u32| {
            let parte = u64::from(t.saturating_sub(t0)) * u64::from(d1.saturating_sub(d0)) / u64::from((t1 - t0).max(1));
            d0 + parte.min(u64::from(d1.saturating_sub(d0))) as u32
        };
        if t <= c.t_min {
            c.ciclo_min
        } else if t <= c.t_med {
            entre(c.t_min, c.t_med, c.ciclo_min, c.ciclo_med)
        } else if t <= c.t_alta {
            entre(c.t_med, c.t_alta, c.ciclo_med, c.ciclo_alto)
        } else if t < c.t_max {
            entre(c.t_alta, c.t_max, c.ciclo_alto, TODO)
        } else {
            TODO
        }
    }

    /// Según la temperatura, en milésimas de grado. `forzar` lo pone al máximo.
    pub fn ajustar(&mut self, mmio: &Mmio, temperatura_mc: i32, forzar: bool) -> Result<(), Fallo> {
        let t = (temperatura_mc.max(0) / 10) as u32;
        if !forzar && t < self.curva.t_min {
            self.soltar(mmio);
            return Ok(());
        }
        if !forzar && self.antes.is_none() && t < self.curva.t_med {
            return Ok(());
        }
        let mut ciclo = if forzar { TODO } else { self.pedido(t) };
        // Para bajar, la temperatura tiene que haber caído la histéresis.
        if self.antes.is_some() && !forzar && ciclo < self.ciclo && t.saturating_add(self.curva.histeresis) > self.a {
            ciclo = self.ciclo;
        }
        if self.antes.is_some() && ciclo == self.ciclo {
            return Ok(());
        }
        let maximo = self.leer(mmio, 1) & CICLO_FIJO;
        if maximo == 0 {
            return Err(Fallo::nuevo(Causa::Protocolo, format!("el control del ventilador no declara su ciclo máximo")));
        }
        let duro = (u64::from(ciclo.min(TODO)) * u64::from(maximo) / u64::from(TODO)) as u32;
        self.escribir(mmio, 0, self.leer(mmio, 0) & !CICLO_FIJO | duro);
        let ctrl2 = self.leer(mmio, 2);
        if self.antes.is_none() {
            self.antes = Some(ctrl2);
        }
        self.escribir(mmio, 2, ctrl2 & !(MODO | TEMPERATURA_MINIMA) | MODO_FIJO);
        self.ciclo = ciclo;
        self.a = t;
        Ok(())
    }

    /// Devuelve el ventilador a como estaba.
    pub fn soltar(&mut self, mmio: &Mmio) {
        if let Some(antes) = self.antes.take() {
            let ctrl2 = self.leer(mmio, 2);
            let devueltos = MODO | TEMPERATURA_MINIMA;
            self.escribir(mmio, 2, ctrl2 & !devueltos | antes & devueltos);
        }
    }

    /// Tras perder la energía ya no hay nada que devolver.
    pub fn olvidar(&mut self) {
        self.antes = None;
    }

    /// El ciclo que se está poniendo, en por ciento, si se tomó el ventilador.
    pub fn puesto(&self) -> Option<u32> {
        self.antes.map(|_| self.ciclo / 100)
    }
}
