//! I²C y SMBus: el bus, y un aparato que cuelga de él.

use alloc::string::String;
use alloc::vec::Vec;

use crate::avisos::Avisos;
use crate::buses::acpi::AparatoAcpi;
use crate::buses::i3c::BusI3c;
use crate::fallo::{Causa, Fallo};

/// Un tramo de una transacción: entre uno y otro hay un inicio repetido, y la
/// parada va al final del último.
pub enum Tramo<'a> {
    Escribir(&'a [u8]),
    Leer(&'a mut [u8]),
}

/// Lo que implementa un controlador de I²C o de SMBus.
pub trait BusI2c: Send + Sync {
    /// Lo de I3C, si este bus lo es.
    fn como_i3c(&self) -> Option<&dyn BusI3c> {
        None
    }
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
    /// `false` si este bus nunca deja escribir en `direccion`, para proteger la
    /// placa. Leer un registro no cuenta como escribir.
    fn se_escribe(&self, _direccion: u16) -> bool {
        true
    }

    /// Como `transferir`, con el byte de comprobación (PEC) de SMBus: se pone al
    /// final de lo que se escribe y se comprueba en lo que se lee. Un tramo
    /// leído de 33 bytes es un bloque: el PEC va tras los bytes que anuncia.
    /// Aquí se calcula por programa; un controlador SMBus usa el suyo.
    fn transferir_con_pec(&self, direccion: u16, velocidad: u32, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        if direccion > 0x7f {
            return Err(Fallo::nuevo(Causa::Argumento, "el PEC es de direcciones de 7 bits"));
        }
        let escritura = (direccion as u8) << 1;
        let (suma, largo_destino): (u8, usize) = match &*tramos {
            [Tramo::Escribir(datos)] if !datos.is_empty() => {
                let mut mensaje = datos.to_vec();
                mensaje.push(pec(pec(0, &[escritura]), datos));
                return self.transferir(direccion, false, velocidad, &mut [Tramo::Escribir(&mensaje)], plazo_ms);
            }
            [Tramo::Leer(destino)] => (pec(0, &[escritura | 1]), destino.len()),
            [Tramo::Escribir(que), Tramo::Leer(destino)] => (pec(pec(pec(0, &[escritura]), que), &[escritura | 1]), destino.len()),
            _ => return Err(Fallo::nuevo(Causa::NoSoportado, "esa combinación de tramos no lleva PEC")),
        };
        let bloque = largo_destino == 33;
        let mut leido = alloc::vec![0u8; largo_destino + 1];
        match tramos {
            [Tramo::Escribir(que), _] => {
                let que: &[u8] = que;
                self.transferir(direccion, false, velocidad, &mut [Tramo::Escribir(que), Tramo::Leer(&mut leido)], plazo_ms)?;
            }
            _ => self.transferir(direccion, false, velocidad, &mut [Tramo::Leer(&mut leido)], plazo_ms)?,
        }
        let largo = if bloque { leido.first().map_or(0, |n| 1 + usize::from(*n)) } else { leido.len() - 1 };
        let (Some(datos), Some(recibido)) = (leido.get(..largo), leido.get(largo)) else {
            return Err(Fallo::nuevo(Causa::Protocolo, "el bloque anunciado no cabe"));
        };
        if pec(suma, datos) != *recibido {
            return Err(Fallo::nuevo(Causa::Protocolo, "el PEC de lo leído no cuadra"));
        }
        let Some(Tramo::Leer(destino)) = tramos.last_mut() else {
            return Ok(());
        };
        destino.fill(0);
        for (d, o) in destino.iter_mut().zip(datos) {
            *d = *o;
        }
        Ok(())
    }
}

/// El CRC-8 del PEC de SMBus (x⁸+x²+x+1), siguiendo desde `suma`.
pub fn pec(mut suma: u8, bytes: &[u8]) -> u8 {
    for byte in bytes {
        suma ^= byte;
        for _ in 0..8 {
            suma = if suma & 0x80 != 0 { (suma << 1) ^ 0x07 } else { suma << 1 };
        }
    }
    suma
}

/// Un aparato de I²C con su dirección, su velocidad y sus líneas ya resueltas.
pub trait AparatoI2c: Send {
    fn direccion(&self) -> u16;
    fn velocidad(&self) -> u32;
    fn transferir(&self, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo>;
    /// Como `transferir`, con PEC (`BusI2c::transferir_con_pec`).
    fn transferir_con_pec(&self, _tramos: &mut [Tramo<'_>], _plazo_ms: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("PEC en este aparato de I²C"))
    }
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
