//! Las órdenes al firmware (H2C): cabecera de ocho bytes con categoría, clase,
//! función y número de secuencia, detrás del descriptor del bus.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::{Con, Fallo};
use realtek_wifi::{Regs, Via};

use crate::chip::Parametros;
use crate::transporte::Bus;

/// Las órdenes del MAC y las de las partes de radio y banda base.
pub const CATEGORIA_MAC: u32 = 1;
pub const CATEGORIA_EXTERNA: u32 = 2;

const TIPO_H2C: u32 = 13;
const TIPO_FIRMWARE: u32 = 14;
/// El largo que cabe en el campo de la cabecera.
const LARGO_MAXIMO: usize = 0x3fff - 8;

/// Pone delante el descriptor de la cola de órdenes.
pub fn con_descriptor(r: &Regs<Bus>, par: &Parametros, carga: &[u8], es_firmware: bool) -> Vec<u8> {
    let largo_desc = if par.orden_corta { 16 } else { 24 };
    let mut largo = carga.len();
    // Por USB, una transferencia múltiplo de 512 bytes no se termina sola.
    let relleno = if r.via() == Via::Usb && (largo + largo_desc) % 512 == 0 { 4 } else { 0 };
    largo += relleno;
    let mut p = alloc::vec![0u8; largo_desc];
    let palabras: [(usize, u32); 2] = if par.orden_corta {
        let tipo = if es_firmware { TIPO_FIRMWARE } else { TIPO_H2C };
        [(0, largo as u32 | tipo << 24), (4, 0)]
    } else {
        // Canal 12 y, para las partes de la imagen, la marca de carga.
        [(0, 12 << 16 | u32::from(es_firmware) << 20), (8, largo as u32)]
    };
    for (i, v) in palabras {
        if let Some(b) = p.get_mut(i..i + 4) {
            b.copy_from_slice(&v.to_le_bytes());
        }
    }
    p.extend_from_slice(carga);
    p.resize(p.len() + relleno, 0);
    p
}

/// El número de secuencia de las órdenes.
#[derive(Default)]
pub struct Ordenes {
    secuencia: u8,
}

/// Qué orden es.
#[derive(Clone, Copy)]
pub struct Orden {
    pub categoria: u32,
    pub clase: u32,
    pub funcion: u32,
    /// Pedir el acuse de que se terminó de ejecutar.
    pub acuse_al_terminar: bool,
}

impl Ordenes {
    pub fn mandar(&mut self, r: &mut Regs<Bus>, par: &Parametros, orden: Orden, carga: &[u8]) -> Result<(), Fallo> {
        if carga.len() > LARGO_MAXIMO {
            return Err(Fallo::protocolo(format!("una orden de {} bytes no cabe en su cabecera", carga.len())));
        }
        // Cada cuarta orden pide además acuse de recibo, como espera el
        // firmware de los chips AX.
        let recibo = self.secuencia % 4 == 0;
        let palabra0 = orden.categoria | orden.clase << 2 | orden.funcion << 8 | u32::from(self.secuencia) << 24;
        let palabra1 = (carga.len() as u32 + 8) | u32::from(recibo) << 14 | u32::from(orden.acuse_al_terminar) << 15;
        let mut p = Vec::with_capacity(8 + carga.len());
        p.extend_from_slice(&palabra0.to_le_bytes());
        p.extend_from_slice(&palabra1.to_le_bytes());
        p.extend_from_slice(carga);
        self.secuencia = self.secuencia.wrapping_add(1);
        let paquete = con_descriptor(r, par, &p, false);
        r.bus
            .mandar(paquete)
            .con(&format!("mandar la orden {:#x}/{:#x}/{:#x}", orden.categoria, orden.clase, orden.funcion))
    }

    /// La primera orden que espera el firmware tras preparar el MAC: cómo quiere
    /// el equipo que reparta el trabajo que hace por su cuenta.
    pub fn ajustar_descarga(&mut self, r: &mut Regs<Bus>, par: &Parametros) -> Result<(), Fallo> {
        let orden = Orden { categoria: CATEGORIA_MAC, clase: 0x9, funcion: 0x14, acuse_al_terminar: true };
        self.mandar(r, par, orden, &[0x09, 0, 0, 0, 0x5e, 0, 0, 0])
    }
}
