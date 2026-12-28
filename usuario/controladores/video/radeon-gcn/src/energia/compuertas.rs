//! El ahorro por compuertas de reloj: el del controlador de memoria, la
//! coherencia de memoria del procesador (HDP) y los motores de copia, puesto
//! desde que se abre; y el de grano medio de los bloques de dibujo y cómputo
//! (MGCG) en Southern y Sea Islands, puesto con un perfil. Las de UVD y VCE las
//! pone el módulo de video.

use controlador::{Causa, Fallo, espera};

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

const RLC_CNTL: u32 = 0x30c0;
const RLC_EN_MARCHA: u32 = 1;
/// El sueño de la memoria del procesador de órdenes.
const CP_MEM_SLP_CNTL: u32 = 0x3079;
const CP_SUENO: u32 = 1;

// Southern Islands.
const SI_MGCG_OVERRIDE: u32 = 0x3100;
const SI_MASCARAS: [u32; 2] = [0x3115, 0x3116];
const SI_SERDES_WR_CTRL: u32 = 0x3117;
const SI_OCUPADOS: [u32; 2] = [0x3119, 0x311a];
const SI_CGTS_SM_CTRL: u32 = 0x2454;
const SI_CGTS_SIN_AHORRO: u32 = 1 << 21 | 1 << 22;
const SI_CGTS_CON_AHORRO: u32 = 0x9694_0200;

// Sea Islands.
const CI_GPM_STAT: u32 = 0x3100;
const CI_GPM_OCUPADO: u32 = 1;
const CI_MGCG_OVERRIDE: u32 = 0x3108;
const CI_MEM_SLP_CNTL: u32 = 0x30c6;
const CI_MASCARAS: [u32; 2] = [0x311d, 0x311e];
const CI_SERDES_WR_CTRL: u32 = 0x311f;
const CI_CU_OCUPADAS: u32 = 0x3121;
const CI_OTROS_OCUPADOS: u32 = 0x3122;
const CI_OTROS: u32 = 0x7_ffff;
const CI_CGTS_SM_CTRL: u32 = 0xf000;
const CI_CGTS_MODO: u32 = 0x7 << 17;
const CI_CGTS_SIN_AHORRO: u32 = 1 << 21 | 1 << 22;
const CI_CGTS_SUMA: u32 = 0xff << 24;
/// Modo 2 encendido y el añadido de los monitores (0x96).
const CI_CGTS_CON_AHORRO: u32 = 2 << 17 | 1 << 20 | 1 << 23 | 0x96 << 24;
const GRBM_GFX_INDEX: u32 = 0xc200;
const A_TODOS: u32 = 0xe000_0000;
const A_TODAS_LAS_INSTANCIAS: u32 = 1 << 30;

/// Lo que se espera a que el RLC y su cadena queden quietos.
const PLAZO_US: u64 = 100_000;

/// Controlador de memoria: los mismos registros en las tres familias.
const MC: [u32; 9] = [0x082e, 0x0830, 0x082f, 0x091e, 0x0cd4, 0x0993, 0x0992, 0x0994, 0x0570];
const MC_COMPUERTA: u32 = 1 << 18;
const MC_SUENO: u32 = 1 << 19;
const HDP_HOST_PATH_CNTL: u32 = 0x0b00;
const HDP_SIN_COMPUERTA: u32 = 1 << 23;
const HDP_MEM_POWER_LS: u32 = 0x0bd4;
const HDP_SUENO: u32 = 1;
/// Los dos motores de copia de Southern Islands.
const DMA_POWER_CNTL: u32 = 0x342f;
const DMA_CLK_CTRL: u32 = 0x3430;
const DMA_SEGUNDO: u32 = 0x0200;
const DMA_SIN_SUENO: u32 = 1 << 8;

/// Los dos motores de copia desde Sea Islands (SDMA).
const SDMA0_POWER_CNTL: u32 = 0x3402;
const SDMA0_CLK_CTRL: u32 = 0x3403;
const SDMA_SEGUNDO: u32 = 0x0200;
/// `SOFT_OVERRIDE0` a `7`: con ellos puestos el reloj no se corta.
const SDMA_SIN_COMPUERTA: u32 = 0xff00_0000;
const SDMA_SUENO: u32 = 1 << 8;

/// Los motores de sombreadores de cada chip de Sea Islands.
fn motores_de_sombra(chip: Chip) -> u32 {
    match chip {
        Chip::Hawaii => 4,
        Chip::Bonaire => 2,
        _ => 1,
    }
}

fn quieto(listo: impl FnMut() -> bool) -> Result<(), Fallo> {
    if espera::hasta(PLAZO_US, listo) {
        Ok(())
    } else {
        Err(Fallo::nuevo(Causa::PlazoVencido, "el RLC no queda quieto para cambiar las compuertas"))
    }
}

/// Pone o quita el ahorro de grano medio de los bloques de dibujo y cómputo.
/// Solo con el motor sin trabajo. `false`: este chip no lo tiene aquí o su RLC
/// no está en marcha.
pub fn graficos(chip: Chip, mmio: &Mmio, ahorrar: bool) -> Result<bool, Fallo> {
    let si = match chip.familia() {
        Familia::Si => true,
        Familia::Ci => false,
        Familia::Vi => return Ok(false),
    };
    let rlc = mmio.leer(RLC_CNTL);
    if rlc == u32::MAX || rlc & RLC_EN_MARCHA == 0 {
        return Ok(false);
    }
    if si {
        if ahorrar {
            mmio.escribir(SI_CGTS_SM_CTRL, SI_CGTS_CON_AHORRO);
            mmio.cambiar(CP_MEM_SLP_CNTL, 0, CP_SUENO);
            mmio.cambiar(SI_MGCG_OVERRIDE, 0x3f, 0);
        } else {
            mmio.cambiar(SI_MGCG_OVERRIDE, 0, 0x3);
            mmio.cambiar(CP_MEM_SLP_CNTL, CP_SUENO, 0);
            mmio.cambiar(SI_CGTS_SM_CTRL, 0, SI_CGTS_SIN_AHORRO);
        }
    } else if ahorrar {
        mmio.cambiar(CP_MEM_SLP_CNTL, 0, CP_SUENO);
        mmio.cambiar(CI_MGCG_OVERRIDE, 0x2, 0x1);
    } else {
        mmio.cambiar(CI_MGCG_OVERRIDE, 0, 0x3);
        mmio.cambiar(CI_MEM_SLP_CNTL, 1, 0);
        mmio.cambiar(CP_MEM_SLP_CNTL, CP_SUENO, 0);
        mmio.cambiar(CI_CGTS_SM_CTRL, 0, CI_CGTS_SIN_AHORRO);
    }

    // La orden va a todos los bloques por la cadena serie, con el RLC parado.
    mmio.escribir(RLC_CNTL, rlc & !RLC_EN_MARCHA);
    let enviado = if si { enviar_si(mmio, ahorrar) } else { enviar_ci(chip, mmio, ahorrar) };
    mmio.escribir(RLC_CNTL, rlc);
    enviado?;
    if !si && ahorrar {
        mmio.cambiar(CI_CGTS_SM_CTRL, CI_CGTS_MODO | CI_CGTS_SIN_AHORRO | CI_CGTS_SUMA, CI_CGTS_CON_AHORRO);
    }
    Ok(true)
}

fn enviar_si(mmio: &Mmio, ahorrar: bool) -> Result<(), Fallo> {
    for registro in SI_OCUPADOS {
        quieto(|| mmio.leer(registro) == 0)?;
    }
    for mascara in SI_MASCARAS {
        mmio.escribir(mascara, u32::MAX);
    }
    mmio.escribir(SI_SERDES_WR_CTRL, if ahorrar { 0x00d0_00ff } else { 0x00e0_00ff });
    Ok(())
}

fn enviar_ci(chip: Chip, mmio: &Mmio, ahorrar: bool) -> Result<(), Fallo> {
    quieto(|| mmio.leer(CI_GPM_STAT) & CI_GPM_OCUPADO == 0)?;
    let mut unidades = Ok(());
    for motor in 0..motores_de_sombra(chip) {
        mmio.escribir(GRBM_GFX_INDEX, A_TODAS_LAS_INSTANCIAS | motor << 16);
        unidades = unidades.and(quieto(|| mmio.leer(CI_CU_OCUPADAS) == 0));
    }
    mmio.escribir(GRBM_GFX_INDEX, A_TODOS);
    unidades?;
    quieto(|| mmio.leer(CI_OTROS_OCUPADOS) & CI_OTROS == 0)?;
    for mascara in CI_MASCARAS {
        mmio.escribir(mascara, u32::MAX);
    }
    // `BPM_ADDR` a todas, y la orden de dejar o de forzar los relojes.
    mmio.escribir(CI_SERDES_WR_CTRL, 0xff | if ahorrar { 1 << 22 } else { 1 << 23 });
    Ok(())
}

/// Enciende lo que este chip admite. Se repite tras cada suspensión.
pub fn encender(chip: Chip, mmio: &Mmio) {
    if matches!(chip, Chip::Topaz | Chip::VegaM) {
        return;
    }
    mmio.cambiar(HDP_HOST_PATH_CNTL, HDP_SIN_COMPUERTA, 0);
    mmio.cambiar(HDP_MEM_POWER_LS, 0, HDP_SUENO);
    if !chip.integrada() {
        // Tahiti no duerme las memorias del controlador.
        let bits = if chip == Chip::Tahiti { MC_COMPUERTA } else { MC_COMPUERTA | MC_SUENO };
        for registro in MC {
            mmio.cambiar(registro, 0, bits);
        }
    }
    if chip.familia() == Familia::Si {
        for motor in [0, DMA_SEGUNDO] {
            mmio.cambiar(DMA_POWER_CNTL + motor, DMA_SIN_SUENO, 0);
            mmio.escribir(DMA_CLK_CTRL + motor, 0x0000_0100);
        }
    } else {
        for motor in [0, SDMA_SEGUNDO] {
            mmio.cambiar(SDMA0_CLK_CTRL + motor, SDMA_SIN_COMPUERTA, 0);
            mmio.cambiar(SDMA0_POWER_CNTL + motor, 0, SDMA_SUENO);
        }
    }
}
