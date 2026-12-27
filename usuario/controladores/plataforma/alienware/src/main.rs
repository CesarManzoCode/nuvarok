//! Las Alienware y las Dell G por el bloque «WMAX» (AWCC): perfiles térmicos,
//! giro de los ventiladores y temperaturas, según los números de recurso que el
//! propio firmware enumera. El «G-Mode», el refuerzo de ventiladores y las
//! luces no se ofrecen. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::{Clase, ControladorPlataforma, Lectura, Orden, Perfil, Plataforma, Respuesta};
use controlador::{Contexto, Fallo, Regla};
use marcas::{Equipo, Partes, codigo_de, giro, no_admite, perfiles, temperatura_c};
use wmi::Wmi;

const WMAX: &str = "A70591CE-A997-11DA-B012-B622A1EF5492";

controlador::modulo! {
    nombre: "ctl-plataforma-alienware",
    familia: Plataforma,
    reglas: &[Regla::otro("wmi", WMAX)],
    firmware: &[],
    iniciar: iniciar,
}

// Métodos y operaciones.
const INFORMACION: u32 = 0x14;
const MANDO: u32 = 0x15;
const DESCRIPCION: u8 = 0x02;
const RECURSO: u8 = 0x03;
const TEMPERATURA: u8 = 0x04;
const GIRO: u8 = 0x05;
const PERFIL_ACTUAL: u8 = 0x0b;
const ACTIVAR_PERFIL: u8 = 0x01;
const FALLOS: [u32; 2] = [0xffff_ffff, 0xffff_fffe];

/// Los identificadores de perfil (dos juegos, el viejo y el de «USTT»).
const CONOCIDOS: [(Perfil, u32); 10] = [
    (Perfil::Silencioso, 0x96),
    (Perfil::Equilibrado, 0x97),
    (Perfil::EquilibradoRendimiento, 0x98),
    (Perfil::Rendimiento, 0x99),
    (Perfil::Equilibrado, 0xa0),
    (Perfil::EquilibradoRendimiento, 0xa1),
    (Perfil::Fresco, 0xa2),
    (Perfil::Silencioso, 0xa3),
    (Perfil::Rendimiento, 0xa4),
    (Perfil::BajoConsumo, 0xa5),
];

#[derive(Clone, Copy)]
enum Clave {
    Perfil,
    Ventilador(u8),
    Temperatura(u8),
}

struct Alienware {
    wmi: Wmi,
    partes: Partes<Clave>,
    /// Los perfiles que el equipo enumera.
    tabla: Vec<(Perfil, u32)>,
}

fn llamar(wmi: &Wmi, metodo: u32, operacion: u8, uno: u8) -> Result<u32, Fallo> {
    let v = wmi.llamar(WMAX, 0, metodo, &[operacion, uno, 0, 0])?;
    let v = marcas::entero(&v)? as u32;
    if FALLOS.contains(&v) {
        return Err(Fallo::no_soportado(&format!("AWCC rechazó la operación {:#x}", operacion)));
    }
    Ok(v)
}

fn nombre_de_ventilador(id: u8) -> String {
    match id {
        0x32 => "ventilador del procesador".into(),
        0x33 => "ventilador de la gráfica".into(),
        0x3b => "ventilador del procesador 2".into(),
        0x3c => "ventilador de la gráfica 2".into(),
        _ => format!("ventilador {:#04x}", id),
    }
}

fn nombre_de_temperatura(id: u8) -> String {
    match id {
        0x01 => "procesador".into(),
        0x03 => "frente".into(),
        0x06 => "gráfica".into(),
        _ => format!("temperatura {:#04x}", id),
    }
}

impl Equipo for Alienware {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        "Alienware por WMAX\n".into()
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Perfil => perfiles(&self.tabla, llamar(&self.wmi, INFORMACION, PERFIL_ACTUAL, 0)?),
            Clave::Ventilador(id) => giro(u64::from(llamar(&self.wmi, INFORMACION, GIRO, id)?)),
            Clave::Temperatura(id) => temperatura_c(i64::from(llamar(&self.wmi, INFORMACION, TEMPERATURA, id)?)),
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Perfil, Orden::Perfil(p)) => {
                let id = codigo_de(&self.tabla, *p)?;
                llamar(&self.wmi, MANDO, ACTIVAR_PERFIL, id as u8)?;
                Ok(Respuesta::Hecho)
            }
            _ => Err(no_admite()),
        }
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, mut diario, .. } = contexto;
    let wmi = Wmi::nuevo(aparato.acpi()?)?;
    let [ventiladores, temperaturas, otros, cuantos] = llamar(&wmi, INFORMACION, DESCRIPCION, 0)?.to_le_bytes();
    let mut a = Alienware { wmi, partes: Partes::default(), tabla: Vec::new() };
    // Los recursos se enumeran seguidos: ventiladores, temperaturas, otros y perfiles.
    let recurso = |a: &Alienware, i: u8| llamar(&a.wmi, INFORMACION, RECURSO, i).map(|v| v as u8);
    for i in 0..ventiladores.min(16) {
        match recurso(&a, i) {
            Ok(id) => {
                a.partes.agregar(Clase::Sensor, nombre_de_ventilador(id), Clave::Ventilador(id));
            }
            Err(f) => diario.avisar(format!("ventilador {}: {}", i, f)),
        }
    }
    for i in 0..temperaturas.min(16) {
        match recurso(&a, ventiladores.saturating_add(i)) {
            Ok(id) => {
                a.partes.agregar(Clase::Sensor, nombre_de_temperatura(id), Clave::Temperatura(id));
            }
            Err(f) => diario.avisar(format!("temperatura {}: {}", i, f)),
        }
    }
    let primero = ventiladores.saturating_add(temperaturas).saturating_add(otros);
    for i in 0..cuantos.min(16) {
        // Hay equipos que dicen más perfiles de los que tienen.
        let Ok(id) = recurso(&a, primero.saturating_add(i)) else { break };
        if let Some(p) = CONOCIDOS.iter().find(|p| p.1 == u32::from(id)) {
            a.tabla.push(*p);
        }
    }
    if !a.tabla.is_empty() {
        a.partes.agregar(Clase::Perfil, "perfil térmico", Clave::Perfil);
    }
    marcas::controlador(a, diario)
}
