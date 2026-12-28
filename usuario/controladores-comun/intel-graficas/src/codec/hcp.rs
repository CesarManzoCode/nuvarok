//! Lo que H.265 y VP9 comparten en HCP, el motor de video de gen 9 a Xe: cómo
//! se arranca y se cierra un cuadro, sus superficies y sus búferes.

use super::lote::{Lote, cabecera, direccion};
use super::mfx::{self, MFX_WAIT};
use super::superficie::Forma;
use crate::chip::{Chip, Familia};

/// Una orden de HCP.
pub(crate) const fn hcp(orden: u32) -> u32 {
    cabecera(2, 3, 4, 0) | orden << 16
}

const PIPE_MODE_SELECT: u32 = hcp(0x00);
const SURFACE_STATE: u32 = hcp(0x01);
const PIPE_BUF_ADDR_STATE: u32 = hcp(0x02);
const IND_OBJ_BASE_ADDR_STATE: u32 = hcp(0x03);
const CONTROL_STATE: u32 = hcp(0x0a);
pub(crate) const BSD_OBJECT: u32 = hcp(0x20);
/// `VD_PIPELINE_FLUSH`: espera a que HCP acabe y lo vacía.
const VD_PIPELINE_FLUSH: u32 = cabecera(2, 7, 4, 0);

/// Las normas de `HCP_PIPE_MODE_SELECT`.
pub(crate) const HEVC: u32 = 0;
pub(crate) const VP9: u32 = 1;

/// Despierta el pozo de HCP y elige la norma; decodificar es el resto en cero.
pub(crate) fn abrir(l: &mut Lote, chip: &Chip, norma: u32) {
    mfx::despertar_pozo(l, chip, false);
    if chip.graficos >= 1200 {
        // Arranca la tubería.
        l.orden(CONTROL_STATE, 3)[1] = 1;
    }
    if chip.graficos >= 1100 {
        l.palabra(MFX_WAIT);
    }
    let largo = match chip.familia {
        Familia::Skylake | Familia::Broxton => 4,
        _ if chip.graficos >= 1200 => 7,
        _ => 6,
    };
    let o = l.orden(PIPE_MODE_SELECT, largo);
    o[1] = norma << 5;
    // Kaby Lake, Coffee Lake y Gemini Lake piden esto para VP9.
    if norma == VP9 && chip.graficos < 1100 && largo == 6 {
        o[4] = 1 << 6;
    }
    if chip.graficos >= 1100 {
        l.palabra(MFX_WAIT);
    }
}

/// `HCP_SURFACE_STATE` del cuadro `cual` (0 el actual; 2 a 4 las referencias
/// de VP9), en mosaico Y.
pub(crate) fn superficie(l: &mut Lote, chip: &Chip, cual: u32, f: &Forma) {
    let (largo, corrida) = match chip.graficos {
        g if g >= 1200 => (5, 27),
        g if g >= 1100 => (4, 27),
        _ => (3, 28),
    };
    // NV12 o P010.
    let formato: u32 = if f.bytes == 1 { 4 } else { 13 };
    let o = l.orden(SURFACE_STATE, largo);
    o[1] = cual << 28 | (f.paso() - 1);
    o[2] = formato << corrida | f.filas();
}

/// `HCP_PIPE_BUF_ADDR_STATE`, en cero: devuelve la orden para llenarla.
pub(crate) fn buferes<'a>(l: &'a mut Lote, chip: &Chip) -> &'a mut [u32] {
    l.orden(PIPE_BUF_ADDR_STATE, if chip.graficos >= 1100 { 121 } else { 95 })
}

/// `HCP_IND_OBJ_BASE_ADDR_STATE`: el flujo y dónde acaba.
pub(crate) fn flujo(l: &mut Lote, chip: &Chip, va: u64, largo: usize) {
    let o = l.orden(IND_OBJ_BASE_ADDR_STATE, if chip.graficos >= 1100 { 29 } else { 14 });
    direccion(o, 1, va);
    direccion(o, 4, va + (largo as u64 + 4096).next_multiple_of(4096));
}

/// Espera a que el cuadro acabe.
pub(crate) fn cerrar(l: &mut Lote, chip: &Chip) {
    if chip.graficos >= 1200 {
        // Vacía las cachés de memoria de la tubería.
        l.orden(CONTROL_STATE, 3)[2] = 1 << 2;
    }
    // HCP acabó y vaciado, y el intérprete de órdenes de VD libre.
    l.orden(VD_PIPELINE_FLUSH, 2)[1] = 1 << 0 | 1 << 4 | 1 << 16;
}
