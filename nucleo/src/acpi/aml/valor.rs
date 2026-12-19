//! `Valor`: lo que entrega y recibe el intérprete hacia afuera, y su forma
//! serializada para la llamada `AcpiEvaluar` (`comun::llamadas::valor_acpi`).
//!
//! # Formato serializado
//!
//! Todo en little endian, sin relleno ni alineación:
//!
//! | Tipo (`u32`)       | Después                                             |
//! |--------------------|-----------------------------------------------------|
//! | `NINGUNO` (0)      | nada                                                |
//! | `ENTERO` (1)       | el valor, `u64`                                     |
//! | `CADENA` (2)       | largo `u32` y los bytes (ASCII, sin cero final)     |
//! | `BUFER` (3)        | largo `u32` y los bytes                             |
//! | `PAQUETE` (4)      | cantidad `u32` y cada elemento serializado          |
//! | `REFERENCIA` (5)   | largo `u32` y la ruta absoluta (`\_SB_.PCI0`)       |
//!
//! Los argumentos de `AcpiEvaluar` van como una cantidad `u32` (de 0 a 7)
//! seguida de cada argumento con el formato de arriba. Como la llamada no lleva
//! el largo de los argumentos, el formato se delimita solo.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use comun::llamadas::valor_acpi;

use super::ErrorAml;

/// Anidamiento máximo de un argumento recibido desde afuera.
const MAX_ANIDAMIENTO_ARGUMENTOS: usize = 16;
/// Argumentos máximos de un método de AML.
const MAX_ARGUMENTOS: u32 = 7;

/// Valor de ACPI copiado fuera del intérprete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Valor {
    /// Sin valor (un método que no devuelve nada, un objeto sin iniciar).
    Ninguno,
    Entero(u64),
    Cadena(String),
    Bufer(Vec<u8>),
    Paquete(Vec<Valor>),
    /// Referencia a un objeto del espacio de nombres, por su ruta absoluta.
    Referencia(String),
}

impl Valor {
    pub fn como_entero(&self) -> Option<u64> {
        match self {
            Valor::Entero(v) => Some(*v),
            _ => None,
        }
    }

    pub fn como_cadena(&self) -> Option<&str> {
        match self {
            Valor::Cadena(s) => Some(s),
            _ => None,
        }
    }

    pub fn como_bufer(&self) -> Option<&[u8]> {
        match self {
            Valor::Bufer(b) => Some(b),
            _ => None,
        }
    }

    pub fn como_paquete(&self) -> Option<&[Valor]> {
        match self {
            Valor::Paquete(p) => Some(p),
            _ => None,
        }
    }

    /// Código de tipo de `comun::llamadas::valor_acpi`.
    pub const fn tipo(&self) -> u32 {
        match self {
            Valor::Ninguno => valor_acpi::NINGUNO,
            Valor::Entero(_) => valor_acpi::ENTERO,
            Valor::Cadena(_) => valor_acpi::CADENA,
            Valor::Bufer(_) => valor_acpi::BUFER,
            Valor::Paquete(_) => valor_acpi::PAQUETE,
            Valor::Referencia(_) => valor_acpi::REFERENCIA,
        }
    }

    /// Bytes que ocupa serializado.
    pub fn largo_serializado(&self) -> usize {
        4 + match self {
            Valor::Ninguno => 0,
            Valor::Entero(_) => 8,
            Valor::Cadena(s) | Valor::Referencia(s) => 4 + s.len(),
            Valor::Bufer(b) => 4 + b.len(),
            Valor::Paquete(p) => 4 + p.iter().map(Valor::largo_serializado).sum::<usize>(),
        }
    }

    /// Agrega el valor serializado al final de `salida`.
    pub fn serializar(&self, salida: &mut Vec<u8>) {
        salida.extend_from_slice(&self.tipo().to_le_bytes());
        match self {
            Valor::Ninguno => {}
            Valor::Entero(v) => salida.extend_from_slice(&v.to_le_bytes()),
            Valor::Cadena(s) | Valor::Referencia(s) => {
                salida.extend_from_slice(&(s.len() as u32).to_le_bytes());
                salida.extend_from_slice(s.as_bytes());
            }
            Valor::Bufer(b) => {
                salida.extend_from_slice(&(b.len() as u32).to_le_bytes());
                salida.extend_from_slice(b);
            }
            Valor::Paquete(p) => {
                salida.extend_from_slice(&(p.len() as u32).to_le_bytes());
                for elemento in p {
                    elemento.serializar(salida);
                }
            }
        }
    }

    /// Lee un valor serializado del principio de `bytes`. Devuelve el valor y
    /// los bytes que ocupó.
    pub fn deserializar(bytes: &[u8]) -> Result<(Valor, usize), ErrorAml> {
        let mut lector = Lector { bytes, pos: 0 };
        let valor = lector.valor(0)?;
        Ok((valor, lector.pos))
    }
}

/// Lee los argumentos de `AcpiEvaluar`: cantidad `u32` y cada valor. Devuelve
/// los argumentos y los bytes que ocuparon.
pub fn deserializar_argumentos(bytes: &[u8]) -> Result<(Vec<Valor>, usize), ErrorAml> {
    let mut lector = Lector { bytes, pos: 0 };
    let cantidad = lector.u32()?;
    if cantidad > MAX_ARGUMENTOS {
        return Err(fallo!(
            ArgumentoInvalido,
            "{} argumentos; un método de ACPI recibe como mucho {}",
            cantidad,
            MAX_ARGUMENTOS
        ));
    }
    let mut argumentos = Vec::with_capacity(cantidad as usize);
    for _ in 0..cantidad {
        argumentos.push(lector.valor(0)?);
    }
    Ok((argumentos, lector.pos))
}

struct Lector<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Lector<'_> {
    fn tomar(&mut self, n: usize) -> Result<&[u8], ErrorAml> {
        let fin = self
            .pos
            .checked_add(n)
            .filter(|&f| f <= self.bytes.len())
            .ok_or_else(|| fallo!(ArgumentoInvalido, "el valor serializado se termina antes de tiempo"))?;
        let trozo = &self.bytes[self.pos..fin];
        self.pos = fin;
        Ok(trozo)
    }

    fn u32(&mut self) -> Result<u32, ErrorAml> {
        let b = self.tomar(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, ErrorAml> {
        let b = self.tomar(8)?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    fn bytes_con_largo(&mut self) -> Result<Vec<u8>, ErrorAml> {
        let largo = self.u32()? as usize;
        Ok(self.tomar(largo)?.to_vec())
    }

    fn texto(&mut self) -> Result<String, ErrorAml> {
        String::from_utf8(self.bytes_con_largo()?)
            .map_err(|_| fallo!(ArgumentoInvalido, "una cadena serializada no es UTF-8 válido"))
    }

    fn valor(&mut self, profundidad: usize) -> Result<Valor, ErrorAml> {
        if profundidad > MAX_ANIDAMIENTO_ARGUMENTOS {
            return Err(fallo!(
                ArgumentoInvalido,
                "valor serializado anidado a más de {} niveles",
                MAX_ANIDAMIENTO_ARGUMENTOS
            ));
        }
        Ok(match self.u32()? {
            valor_acpi::NINGUNO => Valor::Ninguno,
            valor_acpi::ENTERO => Valor::Entero(self.u64()?),
            valor_acpi::CADENA => Valor::Cadena(self.texto()?),
            valor_acpi::BUFER => Valor::Bufer(self.bytes_con_largo()?),
            valor_acpi::REFERENCIA => Valor::Referencia(self.texto()?),
            valor_acpi::PAQUETE => {
                let cantidad = self.u32()? as usize;
                // Cada elemento ocupa al menos 4 bytes: una cantidad mayor que
                // lo que queda es imposible y no se reserva memoria para ella.
                if cantidad > (self.bytes.len() - self.pos) / 4 {
                    return Err(fallo!(
                        ArgumentoInvalido,
                        "un paquete serializado declara {} elementos y no caben",
                        cantidad
                    ));
                }
                let mut elementos = Vec::with_capacity(cantidad);
                for _ in 0..cantidad {
                    elementos.push(self.valor(profundidad + 1)?);
                }
                Valor::Paquete(elementos)
            }
            otro => return Err(fallo!(ArgumentoInvalido, "tipo de valor serializado desconocido ({})", otro)),
        })
    }
}

impl fmt::Display for Valor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Valor::Ninguno => write!(f, "(sin valor)"),
            Valor::Entero(v) => write!(f, "{:#x}", v),
            Valor::Cadena(s) => write!(f, "\"{}\"", s),
            Valor::Referencia(r) => write!(f, "RefOf({})", r),
            Valor::Bufer(b) => {
                write!(f, "Buffer({}) {{", b.len())?;
                for (i, byte) in b.iter().take(16).enumerate() {
                    write!(f, "{}{:02x}", if i == 0 { "" } else { " " }, byte)?;
                }
                if b.len() > 16 {
                    write!(f, " …")?;
                }
                write!(f, "}}")
            }
            Valor::Paquete(p) => {
                write!(f, "Package({}) {{", p.len())?;
                for (i, elemento) in p.iter().enumerate() {
                    write!(f, "{}{}", if i == 0 { "" } else { ", " }, elemento)?;
                }
                write!(f, "}}")
            }
        }
    }
}
