//! Las dos colas de la gráfica (la de copias y la gráfica) y lo que comparten:
//! en Volcanic Islands y Polaris, la carga de su microcódigo por el SMU.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Fallo, Firmware};

use crate::chip::{Chip, Familia};
use crate::copias::Copias;
use crate::gfx::{self, Grafica};
use crate::memoria::Gmc;
use crate::smu::Smu;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cola {
    Copias,
    Grafica,
}

impl Cola {
    pub const TODAS: [Cola; 2] = [Cola::Copias, Cola::Grafica];

    pub fn numero(self) -> usize {
        match self {
            Cola::Copias => 0,
            Cola::Grafica => 1,
        }
    }

    /// Lo que se espera a una tanda antes de darla por colgada.
    pub fn plazo_us(self) -> u64 {
        match self {
            Cola::Copias => 2_000_000,
            // Un sombreador largo no es un cuelgue.
            Cola::Grafica => 10_000_000,
        }
    }
}

pub struct Motores {
    familia: Familia,
    pub copias: Option<Copias>,
    pub grafica: Option<Grafica>,
    smu: Option<Smu>,
}

impl Motores {
    /// Lee los archivos y aparta la memoria, sin encender. Lo que no se pueda
    /// tener queda fuera y sale en los avisos.
    pub fn nuevos(gmc: &mut Gmc, firmware: &Firmware, chip: Chip, identificador: u32, revision: u32) -> (Motores, Vec<String>) {
        let mut avisos = Vec::new();
        let familia = chip.familia();
        let mut smu = None;
        if familia == Familia::Vi {
            match Smu::nuevo(gmc, firmware, chip, identificador, revision) {
                Ok(s) => smu = Some(s),
                Err(f) => {
                    avisos.push(format!("sin colas de copias ni gráfica: {f}"));
                    return (Motores { familia, copias: None, grafica: None, smu }, avisos);
                }
            }
        }
        let copias = Copias::nueva(gmc, firmware, chip).map_err(|f| avisos.push(format!("sin motor de copias: {f}"))).ok();
        let grafica = Grafica::nueva(gmc, firmware, chip).map_err(|f| avisos.push(format!("sin cola gráfica: {f}"))).ok();
        (Motores { familia, copias, grafica, smu }, avisos)
    }

    pub fn detener(&mut self, gmc: &Gmc) {
        if let Some(g) = self.grafica.as_mut() {
            g.detener(gmc);
        }
        if let Some(c) = self.copias.as_mut() {
            c.detener(gmc);
        }
    }

    /// Carga el microcódigo y enciende las colas. La que no conteste queda
    /// fuera; se dice por qué.
    pub fn encender(&mut self, gmc: &Gmc) -> Vec<String> {
        let mut fallos = Vec::new();
        self.detener(gmc);
        if let Some(smu) = self.smu.as_mut() {
            if let Err(f) = smu.cargar(gmc) {
                self.copias = None;
                self.grafica = None;
                fallos.push(format!("FALLO: SMU: {f}"));
                return fallos;
            }
        }
        if let Some(c) = self.copias.as_mut() {
            if let Err(f) = c.encender(gmc) {
                fallos.push(format!("FALLO: motor de copias: {f}"));
                self.copias = None;
            }
        }
        if let Some(g) = self.grafica.as_mut() {
            if let Err(f) = g.encender(gmc) {
                fallos.push(format!("FALLO: cola gráfica: {f}"));
                g.detener(gmc);
                self.grafica = None;
            }
        }
        fallos
    }

    pub fn hay(&self, cola: Cola) -> bool {
        match cola {
            Cola::Copias => self.copias.is_some(),
            Cola::Grafica => self.grafica.is_some(),
        }
    }

    pub fn hecha(&self, cola: Cola, numero: u32) -> bool {
        match cola {
            Cola::Copias => self.copias.as_ref().is_some_and(|c| c.hecha(numero)),
            Cola::Grafica => self.grafica.as_ref().is_some_and(|g| g.hecha(numero)),
        }
    }

    /// La última tanda mandada que todavía no terminó.
    pub fn atrasada(&self, cola: Cola) -> Option<u32> {
        let ultima = match cola {
            Cola::Copias => self.copias.as_ref().map(Copias::ultima),
            Cola::Grafica => self.grafica.as_ref().map(Grafica::ultima),
        }?;
        (!self.hecha(cola, ultima)).then_some(ultima)
    }

    pub fn esperar(&self, gmc: &Gmc, cola: Cola, numero: u32, plazo_us: u64) -> Result<(), Fallo> {
        match cola {
            Cola::Copias => self.copias.as_ref().ok_or_else(|| sin(cola))?.esperar(gmc, numero, plazo_us),
            Cola::Grafica => self.grafica.as_ref().ok_or_else(|| sin(cola))?.esperar(gmc, numero, plazo_us),
        }
    }

    /// La palabra con que se rellenan las órdenes de una cola.
    pub fn nada(&self, cola: Cola) -> u32 {
        match (cola, self.familia) {
            (Cola::Grafica, f) => gfx::nada(f),
            (Cola::Copias, Familia::Si) => 0xf000_0000,
            (Cola::Copias, _) => 0,
        }
    }

    pub fn lanzar(&mut self, gmc: &Gmc, cola: Cola, direccion: u64, palabras: u32, vmid: u32) -> Result<u32, Fallo> {
        match cola {
            Cola::Copias => self.copias.as_mut().ok_or_else(|| sin(cola))?.ordenar(gmc, direccion, palabras, vmid),
            Cola::Grafica => self.grafica.as_mut().ok_or_else(|| sin(cola))?.ordenar(gmc, direccion, palabras, vmid),
        }
    }

    /// Reinicia la cola colgada y dice cómo quedó.
    pub fn reiniciar(&mut self, gmc: &Gmc, cola: Cola) -> String {
        match cola {
            Cola::Copias => {
                let Some(c) = self.copias.as_mut() else { return String::from("no hay motor de copias") };
                match c.reiniciar(gmc) {
                    Ok(()) => format!("el motor {} no avanzaba: reiniciado", c.nombre()),
                    Err(f) => {
                        self.copias = None;
                        format!("FALLO: el motor de copias no volvió tras reiniciarlo: {f}")
                    }
                }
            }
            Cola::Grafica => {
                let Some(g) = self.grafica.as_mut() else { return String::from("no hay cola gráfica") };
                match g.reiniciar(gmc) {
                    Ok(()) => String::from("la cola gráfica no avanzaba: reiniciada"),
                    Err(f) => {
                        g.detener(gmc);
                        self.grafica = None;
                        format!("FALLO: la cola gráfica no volvió tras reiniciarla: {f}")
                    }
                }
            }
        }
    }
}

fn sin(cola: Cola) -> Fallo {
    Fallo::no_soportado(match cola {
        Cola::Copias => "trabajos sin motor de copias",
        Cola::Grafica => "trabajos sin cola gráfica",
    })
}
