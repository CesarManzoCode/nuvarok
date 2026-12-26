//! Las Framework con AMD o Core Ultra: temperaturas y ventiladores (solo
//! lectura), tapa, retroiluminación del teclado y límite de carga, por su
//! controlador embebido. Las de Intel anteriores lo anuncian como el del ACPI,
//! que es del núcleo, y no se manejan. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

mod ec;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::concesion::AcpiConcedido;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, LimiteCarga, Magnitud, Orden, Plataforma, Respuesta,
};
use controlador::modulo::Diario;
use controlador::{AparatoModulo, Causa, Contexto, Fallo, Regla};
use marcas::{Equipo, Partes, fuera, giro, niveles, no_admite, sensor};

use ec::{Ec, MAPA_IDENTIDAD};

controlador::modulo! {
    nombre: "ctl-plataforma-framework",
    familia: Plataforma,
    reglas: &[Regla::otro("acpi-concedido", "FRMWC004")],
    firmware: &[],
    iniciar: iniciar,
}

const VERSION_DEL_EC: u16 = 0x0002;
const LEER_TECLADO: u16 = 0x0022;
const FIJAR_TECLADO: u16 = 0x0023;
/// Orden propia de Framework.
const LIMITE: u16 = 0x3e03;
const LIMITE_FIJAR: u8 = 0x02;
const LIMITE_LEER: u8 = 0x08;

const TEMPERATURAS: u16 = 0x00;
const VENTILADORES: u16 = 0x10;
const INTERRUPTORES: u16 = 0x30;
const TAPA_ABIERTA: u8 = 0x01;
/// Desde aquí, una temperatura es que no hay dato.
const SIN_DATO: u8 = 0xfc;
const SIN_VENTILADOR: u16 = 0xffff;
const VENTILADOR_PARADO: u16 = 0xfffe;

#[derive(Clone, Copy)]
enum Clave {
    Temperatura(u16),
    Ventilador(u16),
    Tapa,
    Teclado,
    Limite,
}

struct Framework {
    ec: Ec,
    version: String,
    partes: Partes<Clave>,
}

impl Framework {
    /// Máximo y mínimo.
    fn limite(&self) -> Result<(u8, u8), Fallo> {
        match self.ec.pedir(LIMITE, &[LIMITE_LEER, 0, 0])?.as_slice() {
            [maximo, minimo, ..] => Ok((*maximo, *minimo)),
            _ => Err(Fallo::protocolo("respuesta corta al pedir el límite de carga")),
        }
    }

    fn teclado(&self) -> Result<u8, Fallo> {
        let r = self.ec.pedir(LEER_TECLADO, &[])?;
        match r.as_slice() {
            [porciento, encendido, ..] => Ok(if *encendido == 0 { 0 } else { (*porciento).min(100) }),
            _ => Err(Fallo::protocolo("respuesta corta al pedir la luz del teclado")),
        }
    }
}

impl Equipo for Framework {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        format!("Framework, controlador embebido {}\n", self.version)
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Temperatura(i) => {
                let v = self.ec.mapa8(TEMPERATURAS + i)?;
                if v >= SIN_DATO {
                    return Err(Fallo::nuevo(Causa::NoSoportado, "el sensor no da dato ahora"));
                }
                // Kelvin menos 200.
                sensor(Magnitud::Temperatura, (i64::from(v) + 200) * 1000 - 273_150)
            }
            Clave::Ventilador(i) => match self.ec.mapa16(VENTILADORES + 2 * i)? {
                SIN_VENTILADOR => return Err(Fallo::nuevo(Causa::Ausente, "no hay ese ventilador")),
                VENTILADOR_PARADO => giro(0),
                rpm => giro(u64::from(rpm)),
            },
            Clave::Tapa => Lectura::Tapa(self.ec.mapa8(INTERRUPTORES)? & TAPA_ABIERTA != 0),
            Clave::Teclado => niveles(u32::from(self.teclado()?), 100),
            Clave::Limite => {
                let (maximo, minimo) = self.limite()?;
                Lectura::LimiteCarga(LimiteCarga { inicio: Some(minimo), fin: Some(maximo), finales: Vec::new() })
            }
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Teclado, Orden::Brillo(v)) => {
                let v = u8::try_from(*v).ok().filter(|v| *v <= 100).ok_or_else(|| fuera("el brillo va de 0 a 100"))?;
                self.ec.pedir(FIJAR_TECLADO, &[v])?;
            }
            (Clave::Limite, Orden::LimiteCarga { inicio, fin }) => {
                let (maximo, minimo) = self.limite()?;
                let maximo = fin.unwrap_or(maximo);
                let minimo = inicio.unwrap_or(minimo);
                if maximo > 100 || minimo > maximo {
                    return Err(fuera("el límite de carga va de 0 a 100 y el inicio no pasa del final"));
                }
                // Esta orden no contesta datos.
                self.ec.pedir(LIMITE, &[LIMITE_FIJAR, maximo, minimo])?;
            }
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete, _diario: &mut Diario) -> Vec<controlador::familias::plataforma::Suceso> {
        Vec::new()
    }

    fn despertar(&mut self, _diario: &mut Diario) -> Result<(), Fallo> {
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, mut diario, .. } = contexto;
    let concedido = match aparato {
        AparatoModulo::Otro { bus, conexion } if bus == "acpi-concedido" => conexion
            .downcast::<AcpiConcedido>()
            .map_err(|_| Fallo::nuevo(Causa::Argumento, "«acpi-concedido» sin el aparato concedido"))?,
        _ => return Err(Fallo::nuevo(Causa::Argumento, "se esperaba el aparato del ACPI con concesión")),
    };
    let ec = Ec::nuevo(concedido.concesion.as_ref())?;
    if (ec.mapa8(MAPA_IDENTIDAD)?, ec.mapa8(MAPA_IDENTIDAD + 1)?) != (b'E', b'C') {
        return Err(Fallo::protocolo("no está la firma del controlador embebido en su mapa de memoria"));
    }
    let version = ec.pedir(VERSION_DEL_EC, &[])?;
    // Las dos primeras cadenas son de 32 bytes; la primera es la de solo lectura.
    let version = String::from_utf8_lossy(version.get(..32).unwrap_or(&version).split(|b| *b == 0).next().unwrap_or(&[])).into_owned();
    let mut f = Framework { ec, version, partes: Partes::default() };

    for i in 0..16u16 {
        if f.ec.mapa8(TEMPERATURAS + i)? < SIN_DATO {
            f.partes.agregar(Clase::Sensor, format!("temperatura {}", i + 1), Clave::Temperatura(i));
        }
    }
    for i in 0..4u16 {
        if f.ec.mapa16(VENTILADORES + 2 * i)? != SIN_VENTILADOR {
            f.partes.agregar(Clase::Sensor, format!("ventilador {}", i + 1), Clave::Ventilador(i));
        }
    }
    f.partes.agregar(Clase::Tapa, "tapa", Clave::Tapa);
    match f.teclado() {
        Ok(_) => {
            f.partes.agregar(Clase::LuzTeclado, "luz del teclado", Clave::Teclado);
        }
        Err(e) => diario.anotar(format!("luz del teclado: {}", e)),
    }
    match f.limite() {
        Ok(_) => {
            f.partes.agregar(Clase::LimiteCarga, "límite de carga", Clave::Limite);
        }
        Err(e) => diario.anotar(format!("límite de carga: {}", e)),
    }
    marcas::controlador(f, diario)
}
