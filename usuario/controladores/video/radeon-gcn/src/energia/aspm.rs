//! El ahorro del enlace PCI Express en reposo (ASPM): la tarjeta lleva su lado
//! del enlace a L0s y L1 tras un rato sin tráfico y apaga el PLL en L1. Solo se
//! programa lo que el firmware de la máquina haya habilitado en la capacidad
//! PCIe de la tarjeta, y solo al pedir un perfil. No se toca el corte del reloj
//! de referencia (CLKREQ). Registros y orden en `I-130`.

use biblioteca::Aparato;
use controlador::Fallo;
use controlador::pci::capacidades::{Capacidades, id};

use super::pcie;
use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

/// Control del enlace en la capacidad PCIe; los bits 0 y 1 habilitan L0s y L1.
const CONTROL_DEL_ENLACE: u32 = 0x10;

/// El segundo par índice y dato de Southern Islands, y los de sus dos PHY.
const PCIE_INDICE_SI: u32 = 0x0c;
const PHY_INDICE_SI: [u32; 2] = [0x02, 0x04];

/// Los registros del enlace, comunes en orden a las tres épocas.
struct Registros {
    cntl: u32,
    n_fts: u32,
    cntl3: u32,
    anchura: u32,
    interno: u32,
    cntl2_interno: u32,
    estado: u32,
}

const SI: Registros = Registros {
    cntl: 0xa0,
    n_fts: 0xa3,
    cntl3: 0xb5,
    anchura: 0xa2,
    interno: 0x40,
    cntl2_interno: 0x1c,
    estado: 0x28,
};

const CI: Registros = Registros {
    cntl: 0x1001_00a0,
    n_fts: 0x1001_00a3,
    cntl3: 0x1001_00b5,
    anchura: 0x1001_00a2,
    interno: 0x0140_0040,
    cntl2_interno: 0x1001_001c,
    estado: 0x0140_0028,
};

/// Solo de Volcanic Islands.
const LC_CNTL6: u32 = 0x1001_00bb;
const LC_ENTRENAMIENTO: u32 = 0x1001_00a1;
/// Los PLL de los dos PHY de Sea Islands.
const PHY_CI: [u32; 2] = [0x0110_0000, 0x0210_0000];
const PIF_CNTL: u32 = 0x10;
const PIF_APAGADO: [u32; 4] = [0x12, 0x13, 0x17, 0x18];

const L0S_INACTIVIDAD: u32 = 0xf << 8;
const L1_INACTIVIDAD: u32 = 0xf << 12;
const SIN_PMI_A_L1: u32 = 1 << 16;
const SALIDA_TARDIA_DE_L1: u32 = 1 << 28;
const N_FTS_ENVIADOS: u32 = 0xff;
const N_FTS_IMPUESTOS: u32 = 1 << 8;
const N_FTS_RECIBIDOS: u32 = 0xff << 24;
const A_RECUPERACION: u32 = 1 << 30;
const IGNORAR_EDB: u32 = 1 << 6;
const APAGADO_EN_L1: u32 = 1 << 21;
const CARRILES_DINAMICOS: u32 = 0x3 << 21;
const SUENO_DE_MEMORIAS: u32 = 1 << 16 | 1 << 18 | 1 << 19;
const CARRILES_INVERTIDOS: u32 = 1 << 0 | 1 << 1;
const PLL_EN_TXS2: u32 = 0x7 << 7;
const PLL_EN_APAGADO: u32 = 0x7 << 10;
const PLL_SUBIDA: u32 = 0x7 << 24;
const SALIDA_DE_LS2: u32 = 0x7 << 17;
const SIN_BIT_DE_ENTRENAMIENTO: u32 = 1 << 13;

pub struct Aspm {
    chip: Chip,
    l0s: bool,
    l1: bool,
    /// Las Polaris 12 que piden el arreglo del entrenamiento del enlace.
    entrenamiento: bool,
}

/// Cambia un registro del puerto PCIe solo si algo varía.
fn cambiar(mmio: &Mmio, registro: u32, quitar: u32, poner: u32) {
    let antes = pcie::leer(mmio, registro);
    let despues = antes & !quitar | poner;
    if antes != despues {
        pcie::escribir(mmio, registro, despues);
    }
}

fn par(mmio: &Mmio, indice: u32, registro: u32, quitar: u32, poner: u32) {
    mmio.escribir(indice, registro);
    let antes = mmio.leer(indice + 1);
    let despues = antes & !quitar | poner;
    if antes != despues {
        mmio.escribir(indice, registro);
        mmio.escribir(indice + 1, despues);
    }
}

impl Aspm {
    /// `None`: integrada, chip sin secuencia propia o enlace en el que la
    /// máquina no habilitó ASPM.
    pub fn abrir(chip: Chip, aparato: &Aparato, identificador: u16, revision: u8) -> Result<Option<Aspm>, Fallo> {
        let con_secuencia = match chip.familia() {
            Familia::Si | Familia::Ci => true,
            Familia::Vi => matches!(chip, Chip::Polaris10 | Chip::Polaris11 | Chip::Polaris12 | Chip::VegaM),
        };
        if chip.integrada() || !con_secuencia {
            return Ok(None);
        }
        let capacidades = Capacidades::de(aparato);
        let Some(en) = capacidades.buscar(id::PCIE)? else { return Ok(None) };
        let control = capacidades.leer16(en + CONTROL_DEL_ENLACE)?;
        if control == u16::MAX || control & 3 == 0 {
            return Ok(None);
        }
        let sin_arreglo = matches!(
            (identificador, revision),
            (0x6987, 0xc0 | 0xc1 | 0xc3 | 0xc7) | (0x6981, 0x00 | 0x01 | 0x10)
        );
        Ok(Some(Aspm {
            chip,
            l0s: control & 1 != 0,
            l1: control & 2 != 0,
            entrenamiento: chip == Chip::Polaris12 && !sin_arreglo,
        }))
    }

    /// Deja que el enlace duerma o lo mantiene despierto.
    pub fn poner(&self, dormir: bool, mmio: &Mmio) {
        let r = if self.chip.familia() == Familia::Si { &SI } else { &CI };
        if !dormir {
            cambiar(mmio, r.cntl, L0S_INACTIVIDAD | L1_INACTIVIDAD, SIN_PMI_A_L1);
            return;
        }
        // Volcanic Islands empieza por parar las cuentas de inactividad.
        if self.chip.familia() == Familia::Vi {
            cambiar(mmio, r.cntl, L0S_INACTIVIDAD | L1_INACTIVIDAD, SIN_PMI_A_L1);
        }
        cambiar(mmio, r.n_fts, N_FTS_ENVIADOS, 0x24 | N_FTS_IMPUESTOS);
        cambiar(mmio, r.cntl3, 0, A_RECUPERACION);
        match self.chip.familia() {
            Familia::Si => par(mmio, PCIE_INDICE_SI, r.interno, 0, IGNORAR_EDB),
            _ => cambiar(mmio, r.interno, 0, IGNORAR_EDB),
        }
        if self.chip.familia() == Familia::Vi {
            self.dormir_vi(mmio, r);
        } else {
            self.dormir_si_ci(mmio, r);
        }
        self.sin_l0s_invertido(mmio, r);
        if self.entrenamiento {
            cambiar(mmio, LC_ENTRENAMIENTO, SIN_BIT_DE_ENTRENAMIENTO, 0);
        }
    }

    fn dormir_si_ci(&self, mmio: &Mmio, r: &Registros) {
        let si = self.chip.familia() == Familia::Si;
        let l0s = if self.l0s { 7 << 8 } else { 0 };
        if self.l1 {
            cambiar(mmio, r.cntl, L0S_INACTIVIDAD | L1_INACTIVIDAD | SIN_PMI_A_L1, l0s | 7 << 12);
            // El PLL, apagado en L1: el estado 7 en los dos canales de cada PHY.
            let pll = PLL_EN_TXS2 | PLL_EN_APAGADO;
            for phy in 0..2 {
                for registro in [PIF_APAGADO[0], PIF_APAGADO[1]] {
                    if si {
                        par(mmio, PHY_INDICE_SI[phy], registro, pll, pll);
                    } else {
                        cambiar(mmio, PHY_CI[phy] + registro, pll, pll);
                    }
                }
            }
            // Cape Verde, Pitcairn y Tahiti, además, sin rampa del PLL.
            if si && !matches!(self.chip, Chip::Oland | Chip::Hainan) {
                for indice in PHY_INDICE_SI {
                    for registro in PIF_APAGADO {
                        par(mmio, indice, registro, PLL_SUBIDA, 0);
                    }
                }
            }
            cambiar(mmio, r.anchura, CARRILES_DINAMICOS, CARRILES_DINAMICOS);
            if si {
                let salida = if matches!(self.chip, Chip::Oland | Chip::Hainan) { 5 << 17 } else { 0 };
                for indice in PHY_INDICE_SI {
                    par(mmio, indice, PIF_CNTL, SALIDA_DE_LS2, salida);
                }
            }
        } else {
            cambiar(mmio, r.cntl, L0S_INACTIVIDAD | L1_INACTIVIDAD, l0s | SIN_PMI_A_L1);
        }
        if si {
            par(mmio, PCIE_INDICE_SI, r.cntl2_interno, 0, SUENO_DE_MEMORIAS);
        } else {
            cambiar(mmio, r.cntl2_interno, 0, SUENO_DE_MEMORIAS);
        }
    }

    fn dormir_vi(&self, mmio: &Mmio, r: &Registros) {
        cambiar(mmio, LC_CNTL6, 0, APAGADO_EN_L1);
        cambiar(mmio, r.anchura, 0, CARRILES_DINAMICOS);
        let l0s = if self.l0s { 7 << 8 } else { 0 };
        if self.l1 {
            cambiar(mmio, r.cntl, SIN_PMI_A_L1, l0s | 9 << 12 | SALIDA_TARDIA_DE_L1);
        } else {
            cambiar(mmio, r.cntl, 0, l0s);
        }
    }

    /// Con los carriles invertidos en los dos sentidos, L0s no sirve.
    fn sin_l0s_invertido(&self, mmio: &Mmio, r: &Registros) {
        if pcie::leer(mmio, r.n_fts) & N_FTS_RECIBIDOS != N_FTS_RECIBIDOS {
            return;
        }
        let estado = if self.chip.familia() == Familia::Si {
            mmio.escribir(PCIE_INDICE_SI, r.estado);
            mmio.leer(PCIE_INDICE_SI + 1)
        } else {
            pcie::leer(mmio, r.estado)
        };
        if estado & CARRILES_INVERTIDOS == CARRILES_INVERTIDOS {
            cambiar(mmio, r.cntl, L0S_INACTIVIDAD, 0);
        }
    }

    /// Para el informe.
    pub fn describir(&self) -> &'static str {
        match (self.l0s, self.l1) {
            (true, true) => "L0s y L1",
            (true, false) => "L0s",
            _ => "L1",
        }
    }
}
