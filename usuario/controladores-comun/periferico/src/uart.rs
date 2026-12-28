//! Lo que tienen en común los chips hechos sobre una UART 16550, sean de
//! placa, de PCI o de un puente USB: sus registros y cómo se leen.

use controlador::Fallo;
use controlador::familias::periferico::{LineasSerie, ModoSerial, Paradas, Paridad};

use crate::serie::Recibido;

pub const RBR: u16 = 0;
pub const THR: u16 = 0;
pub const DLL: u16 = 0;
pub const IER: u16 = 1;
pub const DLM: u16 = 1;
pub const IIR: u16 = 2;
pub const FCR: u16 = 2;
pub const EFR: u16 = 2;
pub const LCR: u16 = 3;
pub const MCR: u16 = 4;
pub const LSR: u16 = 5;
pub const MSR: u16 = 6;
pub const SCR: u16 = 7;

pub const IER_DATOS: u8 = 0x01;
pub const IER_VACIO: u8 = 0x02;
pub const IER_LINEA: u8 = 0x04;
pub const IER_MODEM: u8 = 0x08;

pub const FCR_ACTIVAR: u8 = 0x01;
pub const FCR_LIMPIAR_ENTRADA: u8 = 0x02;
pub const FCR_LIMPIAR_SALIDA: u8 = 0x04;
pub const FCR_DMA: u8 = 0x08;

pub const LCR_DOS_PARADAS: u8 = 0x04;
pub const LCR_PARIDAD: u8 = 0x08;
pub const LCR_PAR: u8 = 0x10;
pub const LCR_FIJA: u8 = 0x20;
pub const LCR_CORTE: u8 = 0x40;
pub const LCR_DLAB: u8 = 0x80;
/// El valor de LCR que abre los registros extendidos en los 16C650 y afines.
pub const LCR_EXTENDIDO: u8 = 0xbf;

pub const MCR_DTR: u8 = 0x01;
pub const MCR_RTS: u8 = 0x02;
pub const MCR_OUT1: u8 = 0x04;
/// En las UART de PC, abre la línea de interrupción.
pub const MCR_OUT2: u8 = 0x08;
pub const MCR_LAZO: u8 = 0x10;
/// Control de flujo por el chip (16C550C y 16C750).
pub const MCR_AFE: u8 = 0x20;

pub const LSR_DATOS: u8 = 0x01;
pub const LSR_DESBORDE: u8 = 0x02;
pub const LSR_PARIDAD: u8 = 0x04;
pub const LSR_TRAMA: u8 = 0x08;
pub const LSR_CORTE: u8 = 0x10;
pub const LSR_THR_VACIO: u8 = 0x20;
pub const LSR_VACIO: u8 = 0x40;

pub const EFR_RTS: u8 = 0x40;
pub const EFR_CTS: u8 = 0x80;
pub const EFR_MEJORADO: u8 = 0x10;

/// El valor de LCR para el formato (sin el corte ni el pestillo del divisor).
pub fn formato(modo: &ModoSerial) -> Result<u8, Fallo> {
    let mut v = match modo.bits {
        5..=8 => modo.bits - 5,
        _ => return Err(Fallo::no_soportado("otro número de bits que de 5 a 8")),
    };
    // Con 5 bits, el bit de dos paradas da una y media.
    match (modo.paradas, modo.bits) {
        (Paradas::Una, _) => {}
        (Paradas::UnaYMedia, 5) | (Paradas::Dos, 6..=8) => v |= LCR_DOS_PARADAS,
        _ => return Err(Fallo::no_soportado("una UART 16550 da una parada y media solo con 5 bits, y dos solo con 6 a 8")),
    }
    v |= match modo.paridad {
        Paridad::Ninguna => 0,
        Paridad::Impar => LCR_PARIDAD,
        Paridad::Par => LCR_PARIDAD | LCR_PAR,
        Paridad::Marca => LCR_PARIDAD | LCR_FIJA,
        Paridad::Espacio => LCR_PARIDAD | LCR_PAR | LCR_FIJA,
    };
    Ok(v)
}

/// Las líneas que dice el registro de estado del módem.
pub fn lineas(msr: u8) -> LineasSerie {
    LineasSerie { cts: msr & 0x10 != 0, dsr: msr & 0x20 != 0, ri: msr & 0x40 != 0, cd: msr & 0x80 != 0 }
}

/// Cuenta los errores que trae el registro de estado de la línea.
pub fn anotar(lsr: u8, recibido: &mut Recibido) {
    let e = &mut recibido.errores;
    e.desborde = e.desborde.saturating_add(u64::from(lsr & LSR_DESBORDE != 0));
    e.paridad = e.paridad.saturating_add(u64::from(lsr & LSR_PARIDAD != 0));
    e.trama = e.trama.saturating_add(u64::from(lsr & LSR_TRAMA != 0));
    e.cortes = e.cortes.saturating_add(u64::from(lsr & LSR_CORTE != 0));
}
