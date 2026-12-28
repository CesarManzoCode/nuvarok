//! El reloj de plataforma 3 del PMC de Bay Trail y Cherry Trail, que es el reloj
//! maestro de los códecs que no lo sacan del de bit (ES8316).

use biblioteca::Memoria;
use controlador::Fallo;
use controlador::pci::Registros;

/// El control del reloj 3, en la página de registros del PMC.
const CONTROL: usize = 0x60 + 3 * 4;
const PAGINA: usize = 4096;
// Bits 1..0: el estado; bit 2: la frecuencia (1 = PLL de 19,2 MHz).
const ESTADO: u32 = 0x3;
const ENCENDIDO: u32 = 0x1;
const APAGADO: u32 = 0x2;
const FRECUENCIA: u32 = 1 << 2;

pub(crate) struct Reloj {
    regs: Registros,
    pll: bool,
}

impl Reloj {
    /// `pagina`: la de registros del PMC, que da el servicio de sonido. `pll`: si
    /// los 19,2 MHz salen del PLL (Bay Trail) o del cristal (Cherry Trail).
    pub(crate) fn nuevo(pagina: Memoria, pll: bool) -> Result<Reloj, Fallo> {
        Ok(Reloj { regs: Registros::desde(pagina, 0, PAGINA)?, pll })
    }

    fn cambiar(&self, mascara: u32, valor: u32) {
        let actual = self.regs.leer32(CONTROL);
        self.regs.escribir32(CONTROL, (actual & !mascara) | (valor & mascara));
    }

    /// El firmware puede haberlo dejado en marcha: se apaga para elegir la
    /// frecuencia y se vuelve a encender.
    pub(crate) fn encender(&self) {
        self.apagar();
        self.cambiar(FRECUENCIA, if self.pll { FRECUENCIA } else { 0 });
        self.cambiar(ESTADO, ENCENDIDO);
    }

    pub(crate) fn apagar(&self) {
        self.cambiar(ESTADO, APAGADO);
    }
}

impl Drop for Reloj {
    fn drop(&mut self) {
        self.apagar();
    }
}
