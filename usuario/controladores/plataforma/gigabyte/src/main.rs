//! Las temperaturas de las placas y portátiles Gigabyte por WMI: hasta seis
//! sensores, cada uno un entero con signo de 8 bits en grados. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use controlador::familias::plataforma::{Clase, ControladorPlataforma, Lectura, Plataforma};
use controlador::{Contexto, Fallo, Regla};
use marcas::{Equipo, Partes, entero, temperatura_c};
use wmi::Wmi;

const GIGABYTE: &str = "DEADBEEF-2001-0000-00A0-C90629100000";
const TEMPERATURA: u32 = 0x125;
const SENSORES: u32 = 6;

controlador::modulo! {
    nombre: "ctl-plataforma-gigabyte",
    familia: Plataforma,
    reglas: &[Regla::otro("wmi", GIGABYTE)],
    firmware: &[],
    iniciar: iniciar,
}

struct Gigabyte {
    wmi: Wmi,
    partes: Partes<u32>,
}

/// Los grados de un sensor; `None` si no está (contesta 0).
fn temperatura(wmi: &Wmi, sensor: u32) -> Result<Option<i8>, Fallo> {
    let v = entero(&wmi.llamar(GIGABYTE, 0, TEMPERATURA, &sensor.to_le_bytes())?)?;
    Ok((v != 0).then_some(v as u8 as i8))
}

impl Equipo for Gigabyte {
    type Clave = u32;

    fn partes(&self) -> &Partes<u32> {
        &self.partes
    }

    fn describir(&self) -> String {
        "Gigabyte por WMI\n".into()
    }

    fn leer(&mut self, sensor: u32) -> Result<Lectura, Fallo> {
        match temperatura(&self.wmi, sensor)? {
            Some(t) => Ok(temperatura_c(i64::from(t))),
            None => Err(Fallo::protocolo("el sensor dejó de contestar")),
        }
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, mut diario, .. } = contexto;
    let mut g = Gigabyte { wmi: Wmi::nuevo(aparato.acpi()?)?, partes: Partes::default() };
    for sensor in 0..SENSORES {
        match temperatura(&g.wmi, sensor) {
            Ok(Some(_)) => {
                g.partes.agregar(Clase::Sensor, format!("temperatura {}", sensor + 1), sensor);
            }
            Ok(None) => {}
            Err(f) => diario.avisar(format!("temperatura {}: {}", sensor + 1, f)),
        }
    }
    marcas::controlador(g, diario)
}
