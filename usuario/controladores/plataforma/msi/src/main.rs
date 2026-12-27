//! Las MSI por WMI: el giro de sus ventiladores (bloque de plataforma de MSI,
//! versión 2) y las teclas que llegan por sucesos. Perfiles, límite de carga y
//! luces viven en la memoria del controlador embebido, que no se alcanza desde
//! un módulo. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::familias::plataforma::{Clase, ControladorPlataforma, Lectura, Novedad, Plataforma, Suceso, Tecla};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo, Regla};
use marcas::{AVISO, Equipo, Partes, bytes, giro, suceso};
use wmi::Wmi;

// El mismo identificador lo usa el ejemplo de Microsoft: por eso se comprueba la
// versión antes de ofrecer nada.
const PLATAFORMA: &str = "ABBC0F6E-8EA1-11D1-00A0-C90629100000";
const SUCESOS_MSI: &str = "B6F3EEF2-3D2F-49DC-9DE3-85BCE18C62F2";
const SUCESOS_WIND: &str = "5B3CC38A-40D9-7245-8AE6-1145B751BE3F";

controlador::modulo! {
    nombre: "ctl-plataforma-msi",
    familia: Plataforma,
    reglas: &[Regla::otro("wmi", PLATAFORMA), Regla::otro("wmi", SUCESOS_MSI), Regla::otro("wmi", SUCESOS_WIND)],
    firmware: &[],
    iniciar: iniciar,
}

const LEER_VENTILADORES: u32 = 0x11;
const LEER_VERSION: u32 = 0x1d;
const VERSION: u8 = 2;
/// Los giros llegan como periodo: rpm = esto / valor.
const DIVIDENDO: u32 = 480_000;
/// Las pulsaciones repetidas en menos de esto son la misma.
const REBOTE_NS: i64 = 50_000_000;

#[derive(Clone, Copy)]
enum Clave {
    Teclas,
    Giro(usize),
}

struct Msi {
    wmi: Wmi,
    partes: Partes<Clave>,
    ultima: i64,
}

fn pedir(wmi: &Wmi, metodo: u32) -> Result<Vec<u8>, Fallo> {
    let r = bytes(wmi.llamar(PLATAFORMA, 0, metodo, &[0; 32])?)?;
    match r.first() {
        Some(&bien) if r.len() == 32 && bien != 0 => Ok(r),
        _ => Err(Fallo::nuevo(Causa::Rechazado, format!("el método {:#x} no contestó bien", metodo))),
    }
}

fn periodo(datos: &[u8], canal: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*datos.get(canal * 2 + 1)?, *datos.get(canal * 2 + 2)?]))
}

impl Msi {
    fn suceso_de(&mut self, codigo: u64) -> Option<Suceso> {
        let que = match codigo {
            0xd0 => Novedad::SubirBrillo,
            0xd1 => Novedad::BajarBrillo,
            0xd2 => Novedad::Tecla(Tecla::SubirVolumen),
            0xd3 => Novedad::Tecla(Tecla::BajarVolumen),
            0xd4 => Novedad::Tecla(Tecla::Silencio),
            // Turbo y ahorro.
            0x60 | 0x69 => Novedad::Tecla(Tecla::Perfil),
            0x29 => Novedad::Tecla(Tecla::Otra(0x29)),
            // El resto ya llega por el teclado o no es una tecla.
            _ => return None,
        };
        let ahora = monotonico();
        if ahora.saturating_sub(self.ultima) < REBOTE_NS {
            return None;
        }
        self.ultima = ahora;
        Some(suceso(self.partes.primera(Clase::Teclas)?, que))
    }
}

impl Equipo for Msi {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        "MSI por WMI\n".into()
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Teclas => Lectura::Nada,
            Clave::Giro(canal) => {
                let v = periodo(&pedir(&self.wmi, LEER_VENTILADORES)?, canal)
                    .ok_or_else(|| Fallo::protocolo("respuesta de ventiladores corta"))?;
                giro(u64::from(DIVIDENDO.checked_div(u32::from(v)).unwrap_or(0)))
            }
        })
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, diario: &mut Diario) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        let Some(s) = self.wmi.suceso(paquete) else { return Vec::new() };
        // Un entero, o dos bytes: el código y el estado (no hay «soltada»).
        let codigo = match s.datos {
            Some(d) => match marcas::entero(&d) {
                Ok(n) => Some(n & 0xff),
                Err(f) => {
                    diario.avisar(format!("datos del suceso: {}", f));
                    None
                }
            },
            None => None,
        };
        codigo.and_then(|c| self.suceso_de(c)).into_iter().collect()
    }

    fn dormir(&mut self, diario: &mut Diario) {
        for f in self.wmi.activar_todos(false) {
            diario.avisar(format!("sucesos: {}", f));
        }
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        for f in self.wmi.activar_todos(true) {
            diario.avisar(format!("sucesos: {}", f));
        }
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let mut m = Msi { wmi: Wmi::nuevo(aparato.acpi()?)?, partes: Partes::default(), ultima: 0 };
    if m.wmi.tiene(SUCESOS_MSI) || m.wmi.tiene(SUCESOS_WIND) {
        match m.wmi.avisar(&avisos, AVISO) {
            Ok(()) => {
                m.partes.agregar(Clase::Teclas, "teclas especiales", Clave::Teclas);
                m.despertar(&mut diario)?;
            }
            Err(f) => diario.avisar(format!("sin teclas especiales: {}", f)),
        }
    }
    if m.wmi.tiene(PLATAFORMA) {
        match pedir(&m.wmi, LEER_VERSION) {
            Ok(v) if v.get(1) == Some(&VERSION) => {
                for canal in 0..4 {
                    // Los canales sin ventilador dan 0.
                    if pedir(&m.wmi, LEER_VENTILADORES).ok().and_then(|r| periodo(&r, canal)).is_some_and(|v| v != 0) {
                        m.partes.agregar(Clase::Sensor, format!("ventilador {}", canal + 1), Clave::Giro(canal));
                    }
                }
            }
            Ok(v) => diario.anotar(format!("interfaz de plataforma de versión desconocida: {:?}", v.get(1))),
            Err(f) => diario.anotar(format!("interfaz de plataforma: {}", f)),
        }
    }
    marcas::controlador(m, diario)
}
