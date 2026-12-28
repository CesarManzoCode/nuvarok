//! Los amplificadores de altavoces Cirrus Logic por I²C, unidos por I²S a un
//! códec de HD Audio o al DSP de la máquina: CS35L41 (`l41`) y CS35L54/56/57 (`l56`). Cada aparato de
//! I²C es un amplificador; el equipo los describe en su ACPI.

#![no_std]
#![no_main]

extern crate alloc;

mod datos;
mod l41;
mod l56;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::acpi::{AparatoAcpi, Recurso, Valor};
use controlador::buses::gpio::LineaGpio;
use controlador::buses::i2c::AparatoI2c;
use controlador::familias::sonido::{Componente, Sonido};
use controlador::{Contexto, Fallo, Regla};
use nv::tiempo::Duracion;

controlador::modulo! {
    nombre: "ctl-sonido-cs35l",
    familia: Sonido,
    reglas: &[
        Regla::acpi("CSC3541"),
        Regla::acpi("CLSA3541"),
        Regla::acpi("CSC3551"),
        Regla::acpi("CLSA0100"),
        Regla::acpi("CLSA0101"),
        Regla::acpi("CSC3554"),
        Regla::acpi("CSC3556"),
        Regla::acpi("CSC3557"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const PLAZO_I2C_MS: u32 = 100;

fn dormir_ms(ms: u64) {
    nv::hilo::dormir(Duracion::desde_ms(ms));
}

/// Registros de 32 bits con dirección de 32 bits, los dos con el byte alto primero.
pub struct Registros32 {
    pub i2c: Box<dyn AparatoI2c>,
}

impl Registros32 {
    pub fn leer(&self, registro: u32) -> Result<u32, Fallo> {
        let mut r = [0u8; 4];
        self.i2c
            .pedir(&registro.to_be_bytes(), &mut r, PLAZO_I2C_MS)
            .map_err(|f| f.en(&format!("leer el registro {:#x}", registro)))?;
        Ok(u32::from_be_bytes(r))
    }

    pub fn escribir(&self, registro: u32, valor: u32) -> Result<(), Fallo> {
        let mut b = [0u8; 8];
        for (d, o) in b.iter_mut().zip(registro.to_be_bytes().iter().chain(valor.to_be_bytes().iter())) {
            *d = *o;
        }
        self.i2c.escribir(&b, PLAZO_I2C_MS).map_err(|f| f.en(&format!("escribir {:#x} en el registro {:#x}", valor, registro)))
    }

    pub fn cambiar(&self, registro: u32, mascara: u32, valor: u32) -> Result<(), Fallo> {
        let antes = self.leer(registro)?;
        let despues = (antes & !mascara) | (valor & mascara);
        if despues != antes {
            self.escribir(registro, despues)?;
        }
        Ok(())
    }

    pub fn secuencia(&self, pasos: &[(u32, u32, u32)]) -> Result<(), Fallo> {
        for (registro, valor, espera) in pasos {
            self.escribir(*registro, *valor)?;
            if *espera != 0 {
                nv::hilo::dormir(Duracion::desde_us(u64::from(*espera)));
            }
        }
        Ok(())
    }

    pub fn esperar(&self, registro: u32, bit: u32, ms: u32, que: &str) -> Result<(), Fallo> {
        for _ in 0..ms {
            if self.leer(registro)? & bit != 0 {
                return Ok(());
            }
            dormir_ms(1);
        }
        Err(Fallo::protocolo(format!("el amplificador no llegó a {} (registro {:#x}, bit {:#x}) en {} ms", que, registro, bit, ms)))
    }
}

fn enteros(valor: &Valor) -> Vec<u64> {
    match valor {
        Valor::Entero(n) => alloc::vec![*n],
        Valor::Paquete(lista) => lista.iter().flat_map(enteros).collect(),
        // Los sitios de una referencia se conservan para no correr los demás.
        _ => alloc::vec![0],
    }
}

pub fn propiedad(acpi: &dyn AparatoAcpi, nombre: &str) -> Result<Option<Vec<u64>>, Fallo> {
    Ok(acpi.propiedad(nombre)?.map(|v| enteros(&v)))
}

/// `reset-gpios`: cuatro valores por amplificador (referencia, recurso GPIO,
/// línea, activa en bajo).
pub fn reinicio_dsd(acpi: &dyn AparatoAcpi, i: usize) -> Result<Option<(usize, usize)>, Fallo> {
    let Some(v) = propiedad(acpi, "reset-gpios")? else {
        return Ok(None);
    };
    let base = i.saturating_mul(4);
    let dato = |n: usize| v.get(base.saturating_add(n)).and_then(|x| usize::try_from(*x).ok());
    Ok(dato(1).zip(dato(2)))
}

/// Toma la línea de reinicio y la pone en alto. No la baja: la comparten los
/// amplificadores y el reinicio por programa basta.
fn linea_de_reinicio(acpi: &dyn AparatoAcpi, cual: (usize, usize)) -> Result<Box<dyn LineaGpio>, Fallo> {
    let recursos = acpi.recursos()?;
    let posicion = recursos
        .iter()
        .enumerate()
        .filter(|(_, r)| matches!(r, Recurso::Gpio { .. } | Recurso::InterrupcionGpio { .. }))
        .nth(cual.0)
        .map(|(n, _)| n);
    let Some(n) = posicion else {
        return Err(Fallo::protocolo(format!("el _CRS no tiene el recurso GPIO {}", cual.0)));
    };
    let linea = acpi.gpio(n, cual.1)?;
    linea.escribir(true)?;
    Ok(linea)
}

/// La línea de reinicio, si se puede tomar; si no, la nota de por qué.
pub fn tomar_linea(acpi: &dyn AparatoAcpi, cual: Option<(usize, usize)>, diario: &mut Vec<String>) -> Option<Box<dyn LineaGpio>> {
    match cual.map(|c| linea_de_reinicio(acpi, c)) {
        Some(Ok(l)) => Some(l),
        Some(Err(f)) => {
            // Lo normal en el segundo: la línea ya la tiene el primero.
            diario.push(format!("sin la línea de reinicio ({}): se sigue con el reinicio por programa", f));
            dormir_ms(10);
            None
        }
        None => None,
    }
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, .. } = contexto;
    let i2c = aparato.i2c()?;
    let Some(acpi) = i2c.acpi() else {
        return Err(Fallo::ausente("el aparato del ACPI del amplificador"));
    };
    let hid = acpi.hid();
    let codec = match hid.as_str() {
        "CSC3554" => l56::arrancar(i2c, 0x54),
        "CSC3556" => l56::arrancar(i2c, 0x56),
        "CSC3557" => l56::arrancar(i2c, 0x57),
        _ => l41::arrancar(i2c),
    }?;
    Ok(Componente::Codec(codec))
}
