//! I²C y SMBus: el bus, y un aparato que cuelga de él.

use alloc::string::String;
use alloc::vec::Vec;

use crate::avisos::Avisos;
use crate::buses::acpi::AparatoAcpi;
use crate::fallo::{Causa, Fallo};

/// Un tramo de una transacción: entre uno y otro hay un inicio repetido, y la
/// parada va al final del último.
pub enum Tramo<'a> {
    Escribir(&'a [u8]),
    Leer(&'a mut [u8]),
}

/// Lo que implementa un controlador de I²C o de SMBus.
pub trait BusI2c: Send + Sync {
    fn nombre(&self) -> String;
    /// La velocidad más alta que admite, en Hz.
    fn velocidad_maxima(&self) -> u32;
    /// Bytes que caben en un tramo; un controlador SMBus sin I²C libre da 32.
    fn tramo_maximo(&self) -> usize;
    /// Hace una transacción entera con el aparato `direccion` (7 bits, o 10 con
    /// `diez_bits`). Si nadie contesta es `Causa::Rechazado`. Dos a la vez se
    /// hacen una detrás de otra.
    fn transferir(&self, direccion: u16, diez_bits: bool, velocidad: u32, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo>;
    /// Vuelve a dejar el bus usable si un aparato quedó sujetando la línea.
    fn recuperar(&self) -> Result<(), Fallo>;
}

/// Un aparato de I²C con su dirección, su velocidad y sus líneas ya resueltas.
pub trait AparatoI2c: Send {
    fn direccion(&self) -> u16;
    fn velocidad(&self) -> u32;
    fn transferir(&self, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo>;
    /// Su aparato del ACPI (HID, `_DSM`, encender y apagar), si lo tiene.
    fn acpi(&self) -> Option<&dyn AparatoAcpi>;
    /// Su interrupción (una línea GPIO o de plataforma) llega como el aviso
    /// `aviso`; tras atenderla se llama a `confirmar_interrupcion`.
    fn vincular_interrupcion(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
    fn confirmar_interrupcion(&self) -> Result<(), Fallo>;

    /// Escribe `datos`.
    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        self.transferir(&mut [Tramo::Escribir(datos)], plazo_ms)
    }

    /// Escribe `que` y, sin soltar el bus, lee en `destino`.
    fn pedir(&self, que: &[u8], destino: &mut [u8], plazo_ms: u32) -> Result<(), Fallo> {
        self.transferir(&mut [Tramo::Escribir(que), Tramo::Leer(destino)], plazo_ms)
    }

    fn leer_registro(&self, registro: u8, plazo_ms: u32) -> Result<u8, Fallo> {
        let mut byte = [0u8];
        self.pedir(&[registro], &mut byte, plazo_ms)?;
        Ok(byte[0])
    }

    fn escribir_registro(&self, registro: u8, valor: u8, plazo_ms: u32) -> Result<(), Fallo> {
        self.escribir(&[registro, valor], plazo_ms)
    }

    /// Lectura de bloque de SMBus: el aparato manda primero cuántos bytes siguen.
    fn leer_bloque(&self, registro: u8, plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let mut bytes = [0u8; 33];
        self.pedir(&[registro], &mut bytes, plazo_ms)?;
        let largo = usize::from(bytes[0]);
        match bytes.get(1..1 + largo) {
            Some(datos) if largo != 0 => Ok(datos.to_vec()),
            _ => Err(Fallo::nuevo(
                Causa::Protocolo,
                alloc::format!("el bloque del registro {:#x} dice traer {} bytes", registro, largo),
            )),
        }
    }
}
