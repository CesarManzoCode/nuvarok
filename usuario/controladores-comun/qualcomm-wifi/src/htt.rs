//! Los mensajes HTT de los 802.11ax y 802.11be: la versión, los anillos que
//! lleva el firmware y el alta y la baja de los pares.

use alloc::vec::Vec;

use crate::le::{Armado, o16, o32};

/// Lo que es un anillo para el firmware.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clase {
    /// Buffers del equipo para el MAC (`HOST_BUF`).
    BufEquipo,
    EstadoMonitor,
    BufMonitor,
    DescMonitor,
    DestinoMonitor,
    /// Buffers del equipo que el firmware reparte entre sus MAC.
    BufReparto,
    /// Lo que el MAC devuelve sin entregar (errores).
    Errores,
}

impl Clase {
    fn numero(self) -> u32 {
        match self {
            Clase::BufEquipo => 0,
            Clase::EstadoMonitor => 1,
            Clase::BufMonitor => 2,
            Clase::DescMonitor => 3,
            Clase::DestinoMonitor => 4,
            Clase::BufReparto => 5,
            Clase::Errores => 7,
        }
    }
}

/// Quién escribe el anillo y quién lo lee.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Via {
    HwASw = 0,
    SwAHw = 1,
    SwASw = 2,
}

/// Un anillo que se le presenta al firmware.
#[derive(Clone, Copy, Debug)]
pub struct AnilloFw {
    /// El MAC, desde 0.
    pub mac: u8,
    pub clase: Clase,
    pub via: Via,
    pub base: u64,
    /// Palabras de cada entrada.
    pub palabras: u16,
    pub entradas: u32,
    pub cabeza: u64,
    pub cola: u64,
    /// Dirección y dato del aviso MSI.
    pub msi: Option<(u64, u32)>,
    /// Entradas y µs que juntan un aviso.
    pub lote: u32,
    pub espera_us: u32,
    /// Avisar cuando queden menos; 0 para no avisar.
    pub umbral_bajo: u32,
}

/// Pide la versión de HTT del firmware.
pub fn pedir_version() -> Vec<u8> {
    let mut a = Armado::nuevo();
    a.u32(0);
    a.0
}

pub fn anillo(a: &AnilloFw) -> Vec<u8> {
    // Los que tocan al hardware numeran los MAC desde 1.
    let pdev = match a.via {
        Via::SwASw => u32::from(a.mac),
        _ => u32::from(a.mac) + 1,
    };
    let palabras = u32::from(a.palabras);
    let largo = a.entradas.saturating_mul(palabras).min(0xffff);
    let mut ancho = largo | palabras << 16;
    if a.via == Via::SwAHw {
        // Sin contar las vueltas.
        ancho |= 1 << 25;
    }
    let lote = a.lote.saturating_mul(palabras).min(0x7fff);
    let (msi, dato) = a.msi.unwrap_or((0, 0));
    let mut m = Armado::nuevo();
    m.u32(0xb | (pdev & 0xff) << 8 | a.clase.numero() << 16 | (a.via as u32) << 24)
        .u64(a.base)
        .u32(ancho)
        .u64(a.cabeza)
        .u64(a.cola)
        .u64(msi)
        .u32(dato)
        .u32(lote | (a.espera_us >> 3).min(0xffff) << 16)
        .u32(a.umbral_bajo.saturating_mul(palabras) & 0xffff);
    m.0
}

/// Lo que el firmware le cuenta al equipo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mensaje {
    Version { mayor: u8, menor: u8 },
    /// El par quedó con este número; `marca` y `par_hw` son los de su búsqueda
    /// por índice (0 si el firmware no los da).
    ParAlta { vdev: u8, par: u16, mac: [u8; 6], marca: u16, par_hw: u16 },
    ParBaja { par: u16 },
    Otro(u8),
}

pub fn leer(d: &[u8]) -> Option<Mensaje> {
    if d.len() < 4 {
        return None;
    }
    let info = o32(d, 0);
    let tipo = info as u8;
    Some(match tipo {
        0x00 => Mensaje::Version { mayor: (info >> 16) as u8, menor: (info >> 8) as u8 },
        0x03 | 0x1e => {
            if d.len() < 12 {
                return None;
            }
            let bajo = o32(d, 4).to_le_bytes();
            let alto = o16(d, 8).to_le_bytes();
            let mac = [bajo[0], bajo[1], bajo[2], bajo[3], alto[0], alto[1]];
            let largo = tipo == 0x1e && d.len() >= 16;
            Mensaje::ParAlta {
                vdev: (info >> 8) as u8,
                par: (info >> 16) as u16,
                mac,
                marca: if largo { o16(d, 12) } else { 0 },
                par_hw: if largo { o16(d, 10) } else { 0 },
            }
        }
        0x04 | 0x1f => Mensaje::ParBaja { par: (info >> 16) as u16 },
        _ => Mensaje::Otro(tipo),
    })
}
