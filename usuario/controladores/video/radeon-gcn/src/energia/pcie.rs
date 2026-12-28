//! La velocidad del enlace PCI Express de una tarjeta, que se cambia desde sus
//! registros de puerto (`PCIE_LC_SPEED_CNTL`), y en Southern Islands su anchura
//! (`PCIE_LC_LINK_WIDTH_CNTL`).

use alloc::format;

use biblioteca::Aparato;
use controlador::pci::capacidades::{Capacidades, id};
use controlador::{Causa, Fallo, espera};

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

const PUERTO_INDICE: u32 = 0x0e;
const PUERTO_DATOS: u32 = 0x0f;
const VELOCIDAD_SI: u32 = 0x00a4;
const VELOCIDAD: u32 = 0x1001_00a4;

const ADMITE_GEN2: u32 = 1 << 0;
const ADMITE_GEN3: u32 = 1 << 1;
const POR_PROGRAMA: u32 = 1 << 5;
const SIN_PROGRAMA: u32 = 1 << 6;
const SIN_APARATO: u32 = 1 << 8;
const CAMBIAR: u32 = 1 << 9;
const PLAZO_US: u64 = 100_000;

const ANCHURA_SI: u32 = 0x00a2;
const ANCHO_PEDIDO: u32 = 0x7;
const RECONFIGURAR_AUN_SIN_ARC: u32 = 1 << 7;
const RECONFIGURAR: u32 = 1 << 8;
/// El código de cada número de líneas.
const ANCHOS: [(u8, u32); 5] = [(1, 1), (2, 2), (4, 3), (8, 4), (16, 6)];

/// Las líneas con que va el enlace de una tarjeta de Southern Islands.
pub fn anchura(mmio: &Mmio) -> Option<u8> {
    let codigo = leer(mmio, ANCHURA_SI) >> 4 & ANCHO_PEDIDO;
    ANCHOS.iter().find(|a| a.1 == codigo).map(|a| a.0)
}

/// Pide al enlace otro número de líneas y devuelve con cuántas quedó, que la
/// ranura puede dar menos.
pub fn poner_anchura(lineas: u8, mmio: &Mmio) -> Result<u8, Fallo> {
    let codigo = ANCHOS
        .iter()
        .find(|a| a.0 == lineas)
        .map(|a| a.1)
        .ok_or_else(|| Fallo::protocolo(format!("el enlace PCIe no admite {lineas} líneas")))?;
    let antes = leer(mmio, ANCHURA_SI);
    if antes == u32::MAX {
        return Err(Fallo::protocolo("el enlace PCIe no contesta"));
    }
    escribir(mmio, ANCHURA_SI, antes & !ANCHO_PEDIDO | codigo | RECONFIGURAR | RECONFIGURAR_AUN_SIN_ARC);
    let _ = espera::hasta(PLAZO_US, || anchura(mmio) == Some(lineas));
    anchura(mmio).ok_or_else(|| Fallo::protocolo("el enlace PCIe quedó con una anchura desconocida"))
}

/// En la capacidad PCIe: lo que admite el enlace y su control 2.
const ENLACE_CAPACIDADES: u32 = 0x0c;
const ENLACE_CONTROL_2: u32 = 0x30;
const ENLACE_ESTADO: u32 = 0x12;

/// Cómo está el enlace ahora, según el estado de la capacidad PCIe: la
/// generación (0 es la primera) y cuántas líneas. `None` sin capacidad.
pub fn estado(aparato: &Aparato) -> Result<Option<(u8, u8)>, Fallo> {
    let capacidades = Capacidades::de(aparato);
    let Some(pcie) = capacidades.buscar(id::PCIE)? else { return Ok(None) };
    let estado = capacidades.leer16(pcie + ENLACE_ESTADO)?;
    let generacion = (estado & 0xf).clamp(1, 3) - 1;
    Ok(Some((generacion as u8, (estado >> 4 & 0x3f) as u8)))
}

pub struct Enlace {
    registro: u32,
    /// Generaciones: con la que arrancó y la mayor que sirve.
    pub inicial: u8,
    pub maxima: u8,
    control_2: u32,
}

pub(super) fn leer(mmio: &Mmio, registro: u32) -> u32 {
    mmio.escribir(PUERTO_INDICE, registro);
    let _ = mmio.leer(PUERTO_INDICE);
    mmio.leer(PUERTO_DATOS)
}

pub(super) fn escribir(mmio: &Mmio, registro: u32, valor: u32) {
    mmio.escribir(PUERTO_INDICE, registro);
    let _ = mmio.leer(PUERTO_INDICE);
    mmio.escribir(PUERTO_DATOS, valor);
    let _ = mmio.leer(PUERTO_DATOS);
}

impl Enlace {
    /// `None`: integrada, sin capacidad PCIe o sin más velocidad que una.
    pub fn abrir(chip: Chip, mmio: &Mmio, aparato: &Aparato) -> Result<Option<Enlace>, Fallo> {
        if chip.integrada() {
            return Ok(None);
        }
        let capacidades = Capacidades::de(aparato);
        let Some(pcie) = capacidades.buscar(id::PCIE)? else { return Ok(None) };
        let del_aparato = (capacidades.leer32(pcie + ENLACE_CAPACIDADES)? & 0xf).min(3) as u8;
        let registro = if chip.familia() == Familia::Si { VELOCIDAD_SI } else { VELOCIDAD };
        let estado = leer(mmio, registro);
        if estado == u32::MAX {
            return Ok(None);
        }
        let de_fabrica = if estado & ADMITE_GEN3 != 0 {
            3
        } else if estado & ADMITE_GEN2 != 0 {
            2
        } else {
            1
        };
        let maxima = de_fabrica.min(del_aparato);
        if maxima < 2 {
            return Ok(None);
        }
        let inicial = (((estado >> 13 & 3) + 1) as u8).min(maxima);
        Ok(Some(Enlace { registro, inicial, maxima, control_2: pcie + ENLACE_CONTROL_2 }))
    }

    /// La generación a la que va ahora.
    pub fn actual(&self, mmio: &Mmio) -> u8 {
        ((leer(mmio, self.registro) >> 13 & 3) + 1) as u8
    }

    /// Lleva el enlace a una generación; la ranura puede dar menos.
    pub fn poner(&self, generacion: u8, mmio: &Mmio, aparato: &Aparato) -> Result<(), Fallo> {
        let generacion = generacion.clamp(1, self.maxima);
        let cntl = leer(mmio, self.registro) & !SIN_PROGRAMA | POR_PROGRAMA | SIN_APARATO;
        escribir(mmio, self.registro, cntl);
        let capacidades = Capacidades::de(aparato);
        let control = capacidades.leer16(self.control_2)?;
        capacidades.escribir16(self.control_2, control & !0xf | u16::from(generacion))?;
        escribir(mmio, self.registro, leer(mmio, self.registro) | CAMBIAR);
        if !espera::hasta(PLAZO_US, || leer(mmio, self.registro) & CAMBIAR == 0) {
            return Err(Fallo::nuevo(
                Causa::PlazoVencido,
                format!("el enlace PCIe no terminó de cambiar a la generación {generacion}"),
            ));
        }
        Ok(())
    }
}
