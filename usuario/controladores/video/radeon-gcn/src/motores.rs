//! Las colas de la gráfica (la de copias, la gráfica y la de cómputo) y lo que
//! comparten: lo de fábrica que se pone antes de encenderlas y, en Volcanic
//! Islands y Polaris, la carga de su microcódigo por el SMU.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Fallo, Firmware};

use crate::chip::{Chip, Familia};
use crate::computo::Computo;
use crate::copias::Copias;
use crate::fabrica::{self, Configuracion};
use crate::gfx::Grafica;
use crate::memoria::Gmc;
use crate::pm4;
use crate::smu::Smu;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cola {
    Copias,
    Grafica,
    Computo,
}

impl Cola {
    pub const CUANTAS: usize = 3;
    pub const TODAS: [Cola; Cola::CUANTAS] = [Cola::Copias, Cola::Grafica, Cola::Computo];

    pub fn numero(self) -> usize {
        match self {
            Cola::Copias => 0,
            Cola::Grafica => 1,
            Cola::Computo => 2,
        }
    }

    /// Lo que se espera a una tanda antes de darla por colgada.
    pub fn plazo_us(self) -> u64 {
        match self {
            Cola::Copias => 2_000_000,
            // Un sombreador largo no es un cuelgue.
            Cola::Grafica | Cola::Computo => 10_000_000,
        }
    }
}

pub struct Motores {
    chip: Chip,
    pub copias: Option<Copias>,
    pub grafica: Option<Grafica>,
    pub computo: Option<Computo>,
    /// Las que dejaron de contestar, con su memoria: vuelven con el reinicio de
    /// la gráfica entera.
    caidas: (Option<Copias>, Option<Grafica>, Option<Computo>),
    smu: Option<Smu>,
    /// Cuántos bloques gráficos tiene el chip.
    configuracion: Option<Configuracion>,
}

impl Motores {
    /// Lee los archivos y aparta la memoria, sin encender. Lo que no se pueda
    /// tener queda fuera y sale en los avisos. `bloques` es lo que dice la tabla
    /// `GFX_Info` del BIOS.
    pub fn nuevos(
        gmc: &mut Gmc,
        firmware: &Firmware,
        chip: Chip,
        identificador: u32,
        revision: u32,
        bloques: Option<(u32, u32, u32)>,
    ) -> (Motores, Vec<String>) {
        let mut avisos = Vec::new();
        let caidas = (None, None, None);
        let mut m = Motores { chip, copias: None, grafica: None, computo: None, caidas, smu: None, configuracion: None };
        if chip.familia() == Familia::Vi {
            match Smu::nuevo(gmc, firmware, chip, identificador, revision) {
                Ok(s) => m.smu = Some(s),
                Err(f) => {
                    avisos.push(format!("sin colas de copias, gráfica ni de cómputo: {f}"));
                    return (m, avisos);
                }
            }
        }
        m.copias = Copias::nueva(gmc, firmware, chip).map_err(|f| avisos.push(format!("sin motor de copias: {f}"))).ok();
        match fabrica::configuracion(chip, bloques) {
            Ok(c) => {
                m.configuracion = Some(c);
                m.grafica =
                    Grafica::nueva(gmc, firmware, chip).map_err(|f| avisos.push(format!("sin cola gráfica: {f}"))).ok();
                m.computo = Computo::nuevo(gmc, firmware, chip)
                    .map_err(|f| avisos.push(format!("sin cola de cómputo: {f}")))
                    .ok();
            }
            Err(f) => avisos.push(format!("sin colas gráfica ni de cómputo: {f}")),
        }
        (m, avisos)
    }

    fn apartar_copias(&mut self) {
        self.caidas.0 = self.copias.take().or(self.caidas.0.take());
    }

    fn apartar_grafica(&mut self) {
        self.caidas.1 = self.grafica.take().or(self.caidas.1.take());
    }

    fn apartar_computo(&mut self) {
        self.caidas.2 = self.computo.take().or(self.caidas.2.take());
    }

    /// Tras reiniciar la gráfica entera, las caídas vuelven a probarse en el
    /// siguiente `encender`.
    pub fn revivir(&mut self) {
        self.copias = self.copias.take().or(self.caidas.0.take());
        self.grafica = self.grafica.take().or(self.caidas.1.take());
        self.computo = self.computo.take().or(self.caidas.2.take());
    }

    pub fn detener(&mut self, gmc: &Gmc) {
        if let Some(c) = self.computo.as_mut() {
            c.detener(gmc);
        }
        if let Some(g) = self.grafica.as_mut() {
            g.detener(gmc);
        }
        if let Some(c) = self.copias.as_mut() {
            c.detener(gmc);
        }
    }

    fn imagen_del_mec(&self) -> Option<u64> {
        self.smu.as_ref().and_then(Smu::imagen_del_mec)
    }

    /// Carga el microcódigo, pone lo de fábrica y enciende las colas. La que no
    /// conteste queda fuera; se dice por qué.
    pub fn encender(&mut self, gmc: &Gmc) -> Vec<String> {
        let mut fallos = Vec::new();
        self.detener(gmc);
        if let Some(smu) = self.smu.as_mut() {
            if let Err(f) = smu.cargar(gmc) {
                self.apartar_copias();
                self.apartar_grafica();
                self.apartar_computo();
                fallos.push(format!("FALLO: SMU: {f}"));
                return fallos;
            }
        }
        fabrica::preparar(gmc, self.chip, self.configuracion.as_ref());
        if let Some(c) = self.copias.as_mut() {
            if let Err(f) = c.encender(gmc) {
                fallos.push(format!("FALLO: motor de copias: {f}"));
                self.apartar_copias();
            }
        }
        if let Some(g) = self.grafica.as_mut() {
            if let Err(f) = g.encender(gmc) {
                fallos.push(format!("FALLO: cola gráfica: {f}"));
                g.detener(gmc);
                self.apartar_grafica();
            }
        }
        // En Southern Islands la cola de cómputo es del mismo procesador de
        // órdenes que la gráfica.
        if self.chip.familia() == Familia::Si && self.grafica.is_none() {
            self.apartar_computo();
        }
        let imagen = self.imagen_del_mec();
        if let Some(c) = self.computo.as_mut() {
            if let Err(f) = c.encender(gmc, imagen) {
                fallos.push(format!("FALLO: cola de cómputo: {f}"));
                c.detener(gmc);
                self.apartar_computo();
            }
        }
        fallos
    }

    pub fn hay(&self, cola: Cola) -> bool {
        match cola {
            Cola::Copias => self.copias.is_some(),
            Cola::Grafica => self.grafica.is_some(),
            Cola::Computo => self.computo.is_some(),
        }
    }

    pub fn hecha(&self, cola: Cola, numero: u32) -> bool {
        match cola {
            Cola::Copias => self.copias.as_ref().is_some_and(|c| c.hecha(numero)),
            Cola::Grafica => self.grafica.as_ref().is_some_and(|g| g.hecha(numero)),
            Cola::Computo => self.computo.as_ref().is_some_and(|c| c.hecha(numero)),
        }
    }

    /// La última tanda mandada que todavía no terminó.
    pub fn atrasada(&self, cola: Cola) -> Option<u32> {
        let ultima = match cola {
            Cola::Copias => self.copias.as_ref().map(Copias::ultima),
            Cola::Grafica => self.grafica.as_ref().map(Grafica::ultima),
            Cola::Computo => self.computo.as_ref().map(Computo::ultima),
        }?;
        (!self.hecha(cola, ultima)).then_some(ultima)
    }

    pub fn esperar(&self, gmc: &Gmc, cola: Cola, numero: u32, plazo_us: u64) -> Result<(), Fallo> {
        match cola {
            Cola::Copias => self.copias.as_ref().ok_or_else(|| sin(cola))?.esperar(gmc, numero, plazo_us),
            Cola::Grafica => self.grafica.as_ref().ok_or_else(|| sin(cola))?.esperar(gmc, numero, plazo_us),
            Cola::Computo => self.computo.as_ref().ok_or_else(|| sin(cola))?.esperar(gmc, numero, plazo_us),
        }
    }

    /// La palabra con que se rellenan las órdenes de una cola.
    pub fn nada(&self, cola: Cola) -> u32 {
        match (cola, self.chip.familia()) {
            (Cola::Grafica | Cola::Computo, f) => pm4::nada(f),
            (Cola::Copias, Familia::Si) => 0xf000_0000,
            (Cola::Copias, _) => 0,
        }
    }

    pub fn lanzar(&mut self, gmc: &Gmc, cola: Cola, direccion: u64, palabras: u32, vmid: u32) -> Result<u32, Fallo> {
        match cola {
            Cola::Copias => self.copias.as_mut().ok_or_else(|| sin(cola))?.ordenar(gmc, direccion, palabras, vmid),
            Cola::Grafica => self.grafica.as_mut().ok_or_else(|| sin(cola))?.ordenar(gmc, direccion, palabras, vmid),
            Cola::Computo => self.computo.as_mut().ok_or_else(|| sin(cola))?.ordenar(gmc, direccion, palabras, vmid),
        }
    }

    /// Las colas cuyo trabajo se pierde al reiniciar `cola`: el reinicio de la
    /// parte gráfica se lleva también el cómputo.
    pub fn arrastradas(&self, cola: Cola) -> &'static [Cola] {
        match cola {
            Cola::Copias => &[Cola::Copias],
            Cola::Grafica => &[Cola::Grafica, Cola::Computo],
            Cola::Computo if self.chip.familia() == Familia::Si => &[Cola::Grafica, Cola::Computo],
            Cola::Computo => &[Cola::Computo],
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
                        self.apartar_copias();
                        format!("FALLO: el motor de copias no volvió tras reiniciarlo: {f}")
                    }
                }
            }
            Cola::Grafica => format!("la cola gráfica no avanzaba: {}", self.reiniciar_grafica(gmc)),
            Cola::Computo if self.chip.familia() == Familia::Si => {
                format!("la cola de cómputo no avanzaba: {}", self.reiniciar_grafica(gmc))
            }
            Cola::Computo => format!("la cola de cómputo no avanzaba: {}", self.reiniciar_computo(gmc)),
        }
    }

    fn reiniciar_grafica(&mut self, gmc: &Gmc) -> String {
        let Some(g) = self.grafica.as_mut() else { return String::from("no hay cola gráfica") };
        if let Err(f) = g.reiniciar(gmc) {
            g.detener(gmc);
            self.apartar_grafica();
            if self.chip.familia() == Familia::Si {
                self.apartar_computo();
            }
            return format!("FALLO: la parte gráfica no volvió tras reiniciarla: {f}");
        }
        if self.computo.is_some() {
            return format!("parte gráfica reiniciada; {}", self.reiniciar_computo(gmc));
        }
        String::from("parte gráfica reiniciada")
    }

    fn reiniciar_computo(&mut self, gmc: &Gmc) -> String {
        let imagen = self.imagen_del_mec();
        let Some(c) = self.computo.as_mut() else { return String::from("no hay cola de cómputo") };
        match c.reiniciar(gmc, imagen) {
            Ok(()) => String::from("cola de cómputo encendida de nuevo"),
            Err(f) => {
                c.detener(gmc);
                self.apartar_computo();
                format!("FALLO: la cola de cómputo no volvió tras reiniciarla: {f}")
            }
        }
    }
}

fn sin(cola: Cola) -> Fallo {
    Fallo::no_soportado(match cola {
        Cola::Copias => "trabajos sin motor de copias",
        Cola::Grafica => "trabajos sin cola gráfica",
        Cola::Computo => "trabajos sin cola de cómputo",
    })
}
