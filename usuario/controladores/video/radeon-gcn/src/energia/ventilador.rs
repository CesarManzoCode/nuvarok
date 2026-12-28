//! El ventilador de una tarjeta. De fábrica lo lleva el chip como lo dejó el
//! BIOS. La curva de la placa solo se toma si se pide (perfil de rendimiento),
//! con su histéresis, y siempre con la guardia (`guardia`) vigilando que se la
//! siga atendiendo.

use alloc::rc::Rc;
use alloc::format;

use controlador::{Causa, Fallo};

use super::guardia::{Guardia, MODO, TEMPERATURA_MINIMA};
use super::powerplay::Curva;
use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

const CICLO_FIJO: u32 = 0xff;
const MODO_FIJO: u32 = 1 << 11;
const CTRL2_SI: u32 = 0x1d7;
const CTRL2_SMC: u32 = 0xc030_006c;
const TODO: u32 = 10_000;

pub struct Ventilador {
    smc: bool,
    curva: Curva,
    pedida: bool,
    /// Se crea la primera vez que se pide la curva.
    guardia: Option<Guardia>,
    /// Ciclo puesto, en centésimas de por ciento, y a qué temperatura.
    ciclo: u32,
    a: u32,
}

impl Ventilador {
    pub fn nuevo(chip: Chip, curva: Curva) -> Option<Ventilador> {
        (!chip.integrada()).then_some(Ventilador {
            smc: chip.familia() != Familia::Si,
            curva,
            pedida: false,
            guardia: None,
            ciclo: 0,
            a: 0,
        })
    }

    /// `true` si el chip ya lo tiene en ciclo fijo sin que se lo haya tomado.
    pub fn en_ciclo_fijo(&self, mmio: &Mmio) -> bool {
        let ctrl2 = if self.smc { mmio.leer_smc(CTRL2_SMC) } else { mmio.leer(CTRL2_SI) };
        ctrl2 & MODO == MODO_FIJO
    }

    /// Pide la curva. Sin guardia que vigile no se concede.
    pub fn pedir(&mut self, mmio: &Rc<Mmio>) -> Result<(), Fallo> {
        if self.guardia.is_none() {
            self.guardia = Some(Guardia::nueva(mmio, self.smc)?);
        }
        self.pedida = true;
        Ok(())
    }

    /// Deja de pedirla: el ventilador vuelve al chip.
    pub fn dejar(&mut self) {
        self.pedida = false;
        self.soltar();
    }

    /// El ciclo que la curva pide a `t` centésimas de grado.
    fn pedido(&self, t: u32) -> u32 {
        let c = &self.curva;
        let entre = |t0: u32, t1: u32, d0: u32, d1: u32| {
            let parte = u64::from(t.saturating_sub(t0)) * u64::from(d1.saturating_sub(d0))
                / u64::from(t1.saturating_sub(t0).max(1));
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

    /// Según la temperatura, en milésimas de grado; sin la curva pedida no toca
    /// nada. `forzar` la pone al máximo.
    pub fn ajustar(&mut self, temperatura_mc: i32, forzar: bool) -> Result<(), Fallo> {
        if !self.pedida {
            return Ok(());
        }
        let t = (temperatura_mc.max(0) / 10) as u32;
        let ciclo_pedido = if forzar { TODO } else { self.pedido(t) };
        let (puesto, a, histeresis, t_min, t_med) =
            (self.ciclo, self.a, self.curva.histeresis, self.curva.t_min, self.curva.t_med);
        let Some(guardia) = &self.guardia else { return Ok(()) };
        let (_turno, registros) = guardia.atender();
        let tomado = registros.tomado();
        if !forzar && t < t_min {
            registros.devolver();
            return Ok(());
        }
        if !forzar && !tomado && t < t_med {
            return Ok(());
        }
        let mut ciclo = ciclo_pedido;
        // Para bajar, la temperatura tiene que haber caído la histéresis.
        if tomado && !forzar && ciclo < puesto && t.saturating_add(histeresis) > a {
            ciclo = puesto;
        }
        if tomado && ciclo == puesto {
            return Ok(());
        }
        let maximo = registros.leer(1) & CICLO_FIJO;
        if maximo == 0 {
            registros.devolver();
            return Err(Fallo::nuevo(Causa::Protocolo, format!("el control del ventilador no declara su ciclo máximo")));
        }
        let duro = (u64::from(ciclo.min(TODO)) * u64::from(maximo) / u64::from(TODO)) as u32;
        registros.escribir(0, registros.leer(0) & !CICLO_FIJO | duro);
        let ctrl2 = registros.leer(2);
        registros.tomar(ctrl2);
        registros.escribir(2, ctrl2 & !(MODO | TEMPERATURA_MINIMA) | MODO_FIJO);
        self.ciclo = ciclo;
        self.a = t;
        Ok(())
    }

    /// Devuelve el ventilador al chip; la curva sigue pedida.
    pub fn soltar(&mut self) {
        if let Some(g) = &self.guardia {
            g.soltar();
        }
    }

    /// Tras perder la energía ya no hay nada que devolver.
    pub fn olvidar(&mut self) {
        if let Some(g) = &self.guardia {
            g.olvidar();
        }
    }

    /// El ciclo que se está poniendo, en por ciento, si está tomado.
    pub fn puesto(&self) -> Option<u32> {
        self.guardia.as_ref().is_some_and(Guardia::tomado).then_some(self.ciclo / 100)
    }
}
