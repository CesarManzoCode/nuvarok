//! El reloj del motor gráfico según lo que se le espera.
//!
//! La SMU lo sube por la actividad que promedia, y un escritorio trabaja a ráfagas: el
//! cambio de pantalla acaba antes de que el promedio suba. Aquí se le pide un mínimo en
//! cuanto alguien pasa demasiado tiempo esperando a la gráfica, y se suelta cuando deja
//! de hacer falta.

use core::cell::Cell;

use biblioteca as nv;

use crate::interfaz::{R, Registros};
use crate::smu::v12::{self as smu, Mensaje};

/// Lo que se le puede esperar en un período sin que se note.
const OBJETIVO_US: u64 = 1_500;
/// En cuánto se olvida lo esperado: un cuadro a 75 Hz.
const PERIODO_US: u64 = 13_333;
/// Lo que se mira hacia atrás para bajar.
const CALMA_US: u64 = 1_000_000;

#[derive(Default)]
pub struct Ritmo {
    /// Los límites del motor en MHz; nada hasta la primera vez.
    limites: Cell<Option<(u32, u32)>>,
    /// El mínimo pedido en MHz; 0, ninguno.
    puesto: Cell<u32>,
    /// Lo esperado en el último período, y cuándo se sumó.
    esperado: Cell<(u64, u64)>,
    /// Lo más que hizo falta desde `desde`, en MHz.
    pico: Cell<u32>,
    desde: Cell<u64>,
    /// La SMU no lo admitió: no se vuelve a intentar hasta reiniciarla.
    negado: Cell<bool>,
}

impl Ritmo {
    /// La SMU empezó de nuevo.
    pub fn olvidar(&self) {
        self.puesto.set(0);
        self.pico.set(0);
        self.esperado.set((0, 0));
        self.negado.set(false);
    }

    /// Alguien acaba de esperar `us` a la gráfica.
    pub fn sumar(&self, regs: &dyn Registros, ahora_us: u64, us: u64) -> R<()> {
        if self.negado.get() {
            return Ok(());
        }
        let (antes, cuando) = self.esperado.get();
        let queda = PERIODO_US.saturating_sub(ahora_us.saturating_sub(cuando));
        let esperado = antes * queda / PERIODO_US + us;
        self.esperado.set((esperado, ahora_us));
        let puesto = self.puesto.get();
        if puesto == 0 && esperado <= OBJETIVO_US {
            return Ok(());
        }
        self.con_smu(|| {
            let reloj = if puesto == 0 { smu::mandar(regs, Mensaje::RelojGrafico, 0)? } else { puesto };
            let falta = (u64::from(reloj) * esperado / OBJETIVO_US).min(u64::from(u32::MAX)) as u32;
            self.pico.set(self.pico.get().max(falta));
            // Sin mínimo propio, el reloj leído ya no alcanzó.
            if falta > puesto + puesto / 8 {
                self.poner(regs, falta)?;
                self.desde.set(ahora_us);
                // Lo sumado era con el reloj de antes.
                self.esperado.set((0, ahora_us));
            }
            Ok(())
        })
    }

    /// Baja lo que ya no hace falta. Se llama cada tanto.
    pub fn aflojar(&self, regs: &dyn Registros, ahora_us: u64) -> R<()> {
        if self.negado.get() || self.puesto.get() == 0 || ahora_us.saturating_sub(self.desde.get()) < CALMA_US {
            return Ok(());
        }
        let pico = self.pico.replace(0);
        self.desde.set(ahora_us);
        if pico >= self.puesto.get() { Ok(()) } else { self.con_smu(|| self.poner(regs, pico)) }
    }

    fn con_smu(&self, hacer: impl FnOnce() -> R<()>) -> R<()> {
        let r = hacer();
        self.negado.set(r.is_err());
        r
    }

    fn poner(&self, regs: &dyn Registros, mhz: u32) -> R<()> {
        let (minimo, maximo) = match self.limites.get() {
            Some(l) => l,
            None => {
                let minimo = smu::mandar(regs, Mensaje::RelojGraficoMinimo, 0)?;
                let maximo = smu::mandar(regs, Mensaje::RelojGraficoMaximo, 0)?.max(minimo);
                self.limites.set(Some((minimo, maximo)));
                (minimo, maximo)
            }
        };
        let mhz = mhz.clamp(minimo, maximo);
        let nuevo = if mhz == minimo { 0 } else { mhz };
        if nuevo == self.puesto.get() {
            return Ok(());
        }
        smu::mandar(regs, Mensaje::FijarGraficoMinimo, mhz)?;
        self.puesto.set(nuevo);
        if nv::medir::activa() {
            nv::medir::contador("grafica.minimo_mhz", mhz.into());
        }
        Ok(())
    }

    /// Lo que da la SMU, para la medición.
    pub fn anotar(&self, regs: &dyn Registros) {
        for (nombre, que) in [("grafica.reloj_mhz", Mensaje::RelojGrafico), ("grafica.tejido_mhz", Mensaje::RelojMemoria)] {
            if let Ok(mhz) = smu::mandar(regs, que, 0) {
                nv::medir::contador(nombre, mhz.into());
            }
        }
    }

    pub fn informe(&self) -> alloc::string::String {
        match (self.negado.get(), self.puesto.get()) {
            (true, _) => "la SMU no admite pedirle un mínimo al reloj gráfico".into(),
            (_, 0) => "reloj gráfico: sin mínimo pedido".into(),
            (_, mhz) => alloc::format!("reloj gráfico: mínimo pedido {mhz} MHz"),
        }
    }
}
