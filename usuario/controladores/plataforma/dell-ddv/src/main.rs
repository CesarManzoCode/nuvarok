//! Ventiladores y temperaturas de las Dell por el bloque WMI «DDV»: solo se
//! leen. Las respuestas con datos son un paquete «largo, búfer», y el búfer
//! termina en `0xFF`. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::acpi::Valor;
use controlador::familias::plataforma::{Clase, ControladorPlataforma, Lectura, Plataforma};
use controlador::{Contexto, Fallo, Regla};
use marcas::{Equipo, Partes, bytes, entero, giro, le16, temperatura_c};
use wmi::Wmi;

const DDV: &str = "8A42EA14-4F2A-FD45-6422-0087F7A7E608";
const VERSION: u32 = 0x12;
const VENTILADORES: u32 = 0x20;
const TEMPERATURAS: u32 = 0x22;
const POR_VENTILADOR: usize = 3;
const POR_TEMPERATURA: usize = 5;

controlador::modulo! {
    nombre: "ctl-plataforma-dell-ddv",
    familia: Plataforma,
    reglas: &[Regla::otro("wmi", DDV)],
    firmware: &[],
    iniciar: iniciar,
}

#[derive(Clone, Copy)]
enum Clave {
    Ventilador(usize),
    Temperatura(usize),
}

struct Ddv {
    wmi: Wmi,
    partes: Partes<Clave>,
    version: u64,
}

fn llamar(wmi: &Wmi, metodo: u32) -> Result<Valor, Fallo> {
    wmi.llamar(DDV, 0, metodo, &0u32.to_le_bytes())
}

/// La tabla de un método, sin su `0xFF` final.
fn tabla(wmi: &Wmi, metodo: u32, por_entrada: usize) -> Result<Vec<u8>, Fallo> {
    let Valor::Paquete(p) = llamar(wmi, metodo)? else {
        return Err(Fallo::protocolo("DDV no contestó un paquete"));
    };
    let mut p = p.into_iter();
    let (Some(largo), Some(datos)) = (p.next(), p.next()) else {
        return Err(Fallo::protocolo("paquete DDV incompleto"));
    };
    let largo = entero(&largo)? as usize;
    let mut datos = bytes(datos)?;
    if largo > datos.len() || largo % por_entrada != 1 || datos.get(largo - 1) != Some(&0xff) {
        return Err(Fallo::protocolo(format!("tabla DDV mal formada ({} bytes)", largo)));
    }
    datos.truncate(largo - 1);
    Ok(datos)
}

fn de_ventilador(tipo: u8) -> String {
    format!("ventilador (tipo {:#04x})", tipo)
}

fn de_temperatura(tipo: u8) -> String {
    let nombre = match tipo {
        0x00 => "procesador",
        0x11 => "gráfica",
        0x22 => "memoria",
        0x44 => "ambiente",
        0x52 => "SODIMM",
        0x55 => "disco",
        0x62 => "SODIMM 2",
        0x73 => "puente norte",
        0x83 => "cargador",
        0xbb => "memoria 3",
        _ => "otro",
    };
    String::from(nombre)
}

impl Equipo for Ddv {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        format!("sensores de Dell (DDV versión {})\n", self.version)
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        let fuera = || Fallo::protocolo("el sensor ya no está en la tabla");
        match clave {
            Clave::Ventilador(i) => {
                let t = tabla(&self.wmi, VENTILADORES, POR_VENTILADOR)?;
                le16(&t, i * POR_VENTILADOR + 1).map(|r| giro(u64::from(r))).ok_or_else(fuera)
            }
            Clave::Temperatura(i) => {
                let t = tabla(&self.wmi, TEMPERATURAS, POR_TEMPERATURA)?;
                t.get(i * POR_TEMPERATURA + 1).map(|v| temperatura_c(i64::from(*v as i8))).ok_or_else(fuera)
            }
        }
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, mut diario, .. } = contexto;
    let wmi = Wmi::nuevo(aparato.acpi()?)?;
    let version = entero(&llamar(&wmi, VERSION)?)?;
    if !(2..=3).contains(&version) {
        return Err(Fallo::no_soportado(&format!("DDV versión {}", version)));
    }
    let mut d = Ddv { wmi, partes: Partes::default(), version };
    match tabla(&d.wmi, VENTILADORES, POR_VENTILADOR) {
        Ok(t) => {
            for (i, e) in t.chunks_exact(POR_VENTILADOR).enumerate() {
                d.partes.agregar(Clase::Sensor, de_ventilador(e.first().copied().unwrap_or(0)), Clave::Ventilador(i));
            }
        }
        Err(f) => diario.anotar(format!("ventiladores: {}", f)),
    }
    match tabla(&d.wmi, TEMPERATURAS, POR_TEMPERATURA) {
        Ok(t) => {
            for (i, e) in t.chunks_exact(POR_TEMPERATURA).enumerate() {
                d.partes.agregar(Clase::Sensor, de_temperatura(e.first().copied().unwrap_or(0)), Clave::Temperatura(i));
            }
        }
        Err(f) => diario.anotar(format!("temperaturas: {}", f)),
    }
    marcas::controlador(d, diario)
}
