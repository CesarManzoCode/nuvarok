//! El reinicio de la gráfica entera: una palabra clave en el espacio de
//! configuración PCI devuelve el chip al estado de encendido (`si.c`, `cik.c`,
//! `vi.c`). Se pierden la memoria de video, las pantallas y todos los motores:
//! después hay que levantarlo todo como al despertar. Las integradas no tienen
//! reinicio propio.

use biblioteca::Aparato;
use controlador::pci::capacidades::Capacidades;
use controlador::{Con, Fallo, espera};

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;
use crate::reg;

const CONFIGURACION_DE_REINICIO: u32 = 0x7c;
const DATO_DE_REINICIO: u32 = 0x39d5_e86b;
/// `BIOS_SCRATCH_3`: el BIOS sabe así que el reinicio es por un motor colgado.
const BIOS_SCRATCH_3: u32 = 0x05cc;
const MOTOR_COLGADO: u32 = 1 << 29;
const PLAZO_US: u64 = 100_000;

// Los relojes de Southern Islands pasan a la referencia antes del reinicio.
const CG_SPLL_FUNC_CNTL: u32 = 0x180;
const SPLL_RESET: u32 = 1 << 0;
const SPLL_SLEEP: u32 = 1 << 1;
const SPLL_BYPASS_EN: u32 = 1 << 3;
const CG_SPLL_FUNC_CNTL_2: u32 = 0x181;
const SPLL_CTLREQ_CHG: u32 = 1 << 23;
const SCLK_MUX_UPDATE: u32 = 1 << 26;
const SPLL_STATUS: u32 = 0x185;
const SPLL_CHG_STATUS: u32 = 1 << 1;
const SPLL_CNTL_MODE: u32 = 0x186;
const SPLL_SW_DIR_CONTROL: u32 = 1 << 0;
const MPLL_CNTL_MODE: u32 = 0xaec;
const MPLL_MCLK_SEL: u32 = 1 << 11;

/// Pone los relojes del procesador y de la memoria en la referencia y apaga el
/// PLL del procesador.
fn relojes_a_la_referencia(m: &Mmio) {
    m.cambiar(CG_SPLL_FUNC_CNTL, 0, SPLL_BYPASS_EN);
    m.cambiar(CG_SPLL_FUNC_CNTL_2, 0, SPLL_CTLREQ_CHG);
    // Si no contesta se sigue: el reinicio es lo que lo arregla.
    let _ = espera::hasta(PLAZO_US, || m.leer(SPLL_STATUS) & SPLL_CHG_STATUS != 0);
    m.cambiar(CG_SPLL_FUNC_CNTL_2, SPLL_CTLREQ_CHG | SCLK_MUX_UPDATE, 0);
    m.cambiar(MPLL_CNTL_MODE, MPLL_MCLK_SEL, 0);

    m.cambiar(SPLL_CNTL_MODE, 0, SPLL_SW_DIR_CONTROL);
    m.cambiar(CG_SPLL_FUNC_CNTL, 0, SPLL_RESET);
    m.cambiar(CG_SPLL_FUNC_CNTL, 0, SPLL_SLEEP);
    m.cambiar(SPLL_CNTL_MODE, SPLL_SW_DIR_CONTROL, 0);
}

/// Reinicia el chip. Al volver los registros contestan y el bus está habilitado.
pub fn por_configuracion(aparato: &Aparato, m: &Mmio, chip: Chip) -> Result<(), Fallo> {
    if chip.integrada() {
        return Err(Fallo::no_soportado("reiniciar entera una gráfica integrada"));
    }
    m.cambiar(BIOS_SCRATCH_3, 0, MOTOR_COLGADO);
    if chip.familia() == Familia::Si {
        relojes_a_la_referencia(m);
    }
    // Que no quede nada leyendo ni escribiendo la memoria del sistema.
    aparato.bus_maestro(false).con("AparatoBusMaestro")?;
    Capacidades::de(aparato).escribir32(CONFIGURACION_DE_REINICIO, DATO_DE_REINICIO)?;
    espera::pausa_us(100);
    let volvio = espera::hasta(PLAZO_US, || m.leer(reg::CONFIG_MEMSIZE) != u32::MAX);
    if !volvio {
        return Err(Fallo::ausente("la gráfica después de reiniciarla"));
    }
    aparato.bus_maestro(true).con("AparatoBusMaestro")?;
    m.cambiar(BIOS_SCRATCH_3, MOTOR_COLGADO, 0);
    Ok(())
}
