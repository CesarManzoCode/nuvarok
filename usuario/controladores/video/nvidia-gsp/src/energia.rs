//! Lo que el RM deja medir y elegir del consumo de la gráfica. Los
//! ventiladores, los relojes y la tensión los maneja él.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use controlador::Fallo;
use controlador::familias::video::{Medidas, Perfil};

use crate::chip::Generacion;
use crate::datos::Datos;
use crate::rm::{Cliente, Rm};

const USO: u32 = 0x2080_2096;
const ESTADO: u32 = 0x2080_2068;
const EMPUJAR: u32 = 0x2080_200a;
const TOPE: u32 = 0x2080_208f;

const MUESTRAS: usize = 72;
const LARGO_MUESTRA: usize = 0x308;

pub struct Energia {
    cliente: Cliente,
    /// El RM ya dijo que no da el uso: no se le vuelve a pedir.
    sin_uso: Cell<bool>,
    perfil: Perfil,
}

impl Energia {
    pub fn nueva(rm: &Rc<Rm>) -> Result<Energia, Fallo> {
        Ok(Energia { cliente: rm.cliente()?, sin_uso: Cell::new(false), perfil: Perfil::Automatico })
    }

    /// El sensor de adentro, en milésimas de grado. Solo se sabe dónde está en
    /// las Turing.
    fn temperatura(&self) -> Option<i32> {
        let b = &self.cliente.rm.b;
        if b.chip.generacion != Generacion::Turing {
            return None;
        }
        let v = b.r.leer32(0x2_0460);
        (v & 0x2000_0000 != 0 && v != u32::MAX).then(|| ((v & 0x1_fff8) * 1000 / 256) as i32)
    }

    /// Cuánto trabajó cada motor en la muestra más nueva, en milésimas.
    fn uso(&self) -> Result<Vec<(String, u32)>, Fallo> {
        let largo = MUESTRAS * LARGO_MUESTRA;
        let mut p = Datos::nuevos(0x10 + largo).con(&[(4, largo as u32)]);
        p.p8(0, 2);
        let d = self.cliente.sub(USO, &p)?;
        let nueva = (0..MUESTRAS).map(|n| 0x10 + n * LARGO_MUESTRA).max_by_key(|e| d.n64(*e)).filter(|e| d.n64(*e) != 0);
        let Some(e) = nueva else { return Ok(Vec::new()) };
        // Vienen en centésimas de uno por ciento.
        let una = |(n, nombre): (usize, &str)| (String::from(nombre), (d.n32(e + 8 + n * 0x80) / 10).min(1000));
        Ok(["memoria de video", "gráficos", "codificador", "decodificador"].into_iter().enumerate().map(una).collect())
    }

    pub fn medidas(&self) -> Medidas {
        let mut m = Medidas::default();
        m.temperaturas.extend(self.temperatura().map(|t| (String::from("gráfica"), t)));
        if !self.sin_uso.get() {
            match self.uso() {
                Ok(v) => m.uso = v,
                Err(_) => self.sin_uso.set(true),
            }
        }
        m
    }

    /// El estado de rendimiento de ahora: 0 es el más alto.
    fn estado(&self) -> Result<u32, Fallo> {
        let v = self.cliente.sub(ESTADO, &Datos::nuevos(4))?.n32(0);
        if v == 0 { Err(Fallo::protocolo("el RM no dice en qué estado está")) } else { Ok(v.trailing_zeros()) }
    }

    pub fn fijar_perfil(&mut self, perfil: Perfil) -> Result<(), Fallo> {
        // Hasta que se quite.
        const SIEMPRE: u32 = u32::MAX;
        let empujar = |si: bool| self.cliente.sub(EMPUJAR, &Datos::nuevos(8).con(&[(0, if si { 2 } else { 0 }), (4, if si { SIEMPRE } else { 0 })]));
        let tope = |si: bool| {
            let mut p = Datos::nuevos(0x18);
            p.p8(0, u8::from(si));
            self.cliente.sub(TOPE, &p)
        };
        match perfil {
            Perfil::Ahorro => {
                empujar(false)?;
                tope(true)?;
            }
            Perfil::Automatico => {
                empujar(false)?;
                tope(false)?;
            }
            Perfil::Rendimiento => {
                tope(false)?;
                empujar(true)?;
            }
        }
        self.perfil = perfil;
        Ok(())
    }

    pub fn perfil(&self) -> Perfil {
        self.perfil
    }

    pub fn describir(&self) -> String {
        match self.estado() {
            Ok(e) => format!("energía: perfil {:?}, estado P{}", self.perfil, e),
            Err(f) => format!("energía: perfil {:?}; {}", self.perfil, f),
        }
    }
}
