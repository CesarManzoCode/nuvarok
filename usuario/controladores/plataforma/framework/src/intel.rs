//! Las Framework con Intel de 11.ª a 13.ª generación: su controlador embebido
//! contesta también como el del ACPI, con un espacio de direcciones propio. Por
//! ahí van temperaturas, giros, tapa, luz del teclado y ventilador; el límite de
//! carga no está en ese espacio (I-116).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::concesion::{Concesion, Embebido};
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, Lectura, Magnitud, Mando, Orden, Rescate, Respuesta, Ventilador,
};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};
use marcas::{Equipo, Partes, fuera, giro, niveles, no_admite, sensor};

/// Las de 11.ª, 12.ª y 13.ª generación, por el nombre del producto.
const PRODUCTOS: [&str; 3] = ["Laptop", "Laptop (12th Gen Intel Core)", "Laptop (13th Gen Intel Core)"];
const VERSION: u8 = 0x00;
const LUZ_TECLADO: u8 = 0x03;
/// De 0 a 100; 0xff, lo que mande el firmware.
const VENTILADOR: u8 = 0x04;
const SOLO: u8 = 0xff;
/// Desde aquí se ve el mapa de memoria, de solo lectura (versión 2 o más).
const MAPA: u8 = 0x20;
const TEMPERATURAS: u8 = MAPA;
const GIROS: u8 = MAPA + 0x10;
const IDENTIDAD: u8 = MAPA + 0x20;
const INTERRUPTORES: u8 = MAPA + 0x30;
const TAPA_ABIERTA: u8 = 0x01;
const SIN_DATO: u8 = 0xfc;
const SIN_VENTILADOR: u16 = 0xffff;
const VENTILADOR_PARADO: u16 = 0xfffe;

#[derive(Clone, Copy)]
enum Clave {
    Temperatura(u8),
    Giro(u8),
    Ventilador,
    Tapa,
    Teclado,
}

struct Intel {
    ec: Box<dyn Embebido>,
    producto: String,
    partes: Partes<Clave>,
}

impl Intel {
    fn palabra(&self, en: u8) -> Result<u16, Fallo> {
        Ok(u16::from_le_bytes([self.ec.leer(en)?, self.ec.leer(en + 1)?]))
    }
}

impl Equipo for Intel {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        format!("Framework {}, por el controlador embebido del ACPI\n", self.producto)
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Temperatura(i) => {
                let v = self.ec.leer(TEMPERATURAS + i)?;
                if v >= SIN_DATO {
                    return Err(Fallo::nuevo(Causa::NoSoportado, "el sensor no da dato ahora"));
                }
                // Kelvin menos 200.
                sensor(Magnitud::Temperatura, (i64::from(v) + 200) * 1000 - 273_150)
            }
            Clave::Giro(i) => match self.palabra(GIROS + 2 * i)? {
                SIN_VENTILADOR => return Err(Fallo::nuevo(Causa::Ausente, "no hay ese ventilador")),
                VENTILADOR_PARADO => giro(0),
                rpm => giro(u64::from(rpm)),
            },
            Clave::Ventilador => {
                let v = self.ec.leer(VENTILADOR)?;
                let rpm = self.palabra(GIROS).ok().filter(|r| *r < VENTILADOR_PARADO).map(u32::from);
                Lectura::Ventilador(Ventilador {
                    rpm,
                    porciento: (v <= 100).then_some(v),
                    encendido: rpm != Some(0),
                    manual: v <= 100,
                    niveles: vec![],
                })
            }
            Clave::Tapa => Lectura::Tapa(self.ec.leer(INTERRUPTORES)? & TAPA_ABIERTA != 0),
            Clave::Teclado => niveles(u32::from(self.ec.leer(LUZ_TECLADO)?.min(100)), 100),
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Teclado, Orden::Brillo(v)) => {
                let v = u8::try_from(*v).ok().filter(|v| *v <= 100).ok_or_else(|| fuera("brillo"))?;
                self.ec.escribir(LUZ_TECLADO, v)?;
            }
            (Clave::Ventilador, Orden::Ventilador(Mando::Fijo(p))) => self.ec.escribir(VENTILADOR, (*p).min(100))?,
            (Clave::Ventilador, Orden::Ventilador(Mando::Firmware)) => self.ec.escribir(VENTILADOR, SOLO)?,
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }

    fn rescate(&self) -> Vec<Rescate> {
        vec![Rescate::Embebido { direccion: VENTILADOR, valor: SOLO }]
    }
}

pub fn iniciar(concesion: &dyn Concesion, diario: Diario) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let equipo = marcas::equipo_smbios(concesion)?;
    if equipo.fabricante != "Framework" || !PRODUCTOS.contains(&equipo.producto.as_str()) {
        return Err(Fallo::no_soportado(&format!("«{} {}» por este camino", equipo.fabricante, equipo.producto)));
    }
    let ec = concesion.embebido()?;
    if (ec.leer(IDENTIDAD)?, ec.leer(IDENTIDAD + 1)?) != (b'E', b'C') || ec.leer(VERSION)? < 2 {
        return Err(Fallo::protocolo("el controlador embebido no enseña su mapa de memoria"));
    }
    let mut f = Intel { ec, producto: equipo.producto, partes: Partes::default() };
    for i in 0..16u8 {
        if f.ec.leer(TEMPERATURAS + i)? < SIN_DATO {
            f.partes.agregar(Clase::Sensor, format!("temperatura {}", i + 1), Clave::Temperatura(i));
        }
    }
    for i in 0..4u8 {
        if f.palabra(GIROS + 2 * i)? != SIN_VENTILADOR {
            f.partes.agregar(Clase::Sensor, format!("ventilador {}", i + 1), Clave::Giro(i));
        }
    }
    f.partes.agregar(Clase::Ventilador, "mando del ventilador", Clave::Ventilador);
    f.partes.agregar(Clase::Tapa, "tapa", Clave::Tapa);
    f.partes.agregar(Clase::LuzTeclado, "luz del teclado", Clave::Teclado);
    marcas::controlador(f, diario)
}
