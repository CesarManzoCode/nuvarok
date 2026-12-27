//! Sensores por I²C o SMBus: LM75 y compatibles, los de la memoria (JC-42.4 y
//! SPD5118), ADT7410/7420/7422 y lo básico de PMBus. Solo leen; lo único que se
//! escribe es el modo de conversión de LM75 y ADT74x0, que se devuelve.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::i2c::AparatoI2c;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, IdParte, Lectura, Magnitud, Parte, Plataforma, Sensor,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Causa, Contexto, Fallo, Regla};

const LM75: u64 = 1;
const JC42: u64 = 2;
const SPD5118: u64 = 3;
const ADT: u64 = 4;
const PMBUS: u64 = 5;

controlador::modulo! {
    nombre: "ctl-plataforma-sensores-i2c",
    familia: Plataforma,
    reglas: &[
        Regla::otro("i2c", "spd5118").dato(SPD5118),
        Regla::otro("i2c", "jc42").dato(JC42),
        Regla::acpi("jedec,jc-42.4-temp").dato(JC42),
        Regla::acpi("national,lm75").dato(LM75),
        Regla::acpi("national,lm75a").dato(LM75),
        Regla::acpi("national,lm75b").dato(LM75),
        Regla::acpi("adi,adt75").dato(LM75),
        Regla::acpi("atmel,at30ts74").dato(LM75),
        Regla::acpi("dallas,ds75").dato(LM75),
        Regla::acpi("dallas,ds1775").dato(LM75),
        Regla::acpi("dallas,ds7505").dato(LM75),
        Regla::acpi("gmt,g751").dato(LM75),
        Regla::acpi("maxim,max6625").dato(LM75),
        Regla::acpi("maxim,max31725").dato(LM75),
        Regla::acpi("maxim,mcp980x").dato(LM75),
        Regla::acpi("nxp,pct2075").dato(LM75),
        Regla::acpi("adi,adt7410").dato(ADT),
        Regla::acpi("adi,adt7420").dato(ADT),
        Regla::acpi("adi,adt7422").dato(ADT),
        Regla::acpi("pmbus").dato(PMBUS),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const PLAZO: u32 = 200;
/// Fallos seguidos de ausencia con los que se da por quitado.
const AUSENCIAS: u8 = 3;

// PMBus 1.3, parte II.
const PM_PAGINA: u8 = 0x00;
const PM_VOUT_MODE: u8 = 0x20;
const PM_ESTADO: u8 = 0x79;
const PM_LECTURAS: [(u8, Magnitud, &str); 10] = [
    (0x88, Magnitud::Tension, "tensión de entrada"),
    (0x89, Magnitud::Corriente, "corriente de entrada"),
    (0x8b, Magnitud::Tension, "tensión de salida"),
    (0x8c, Magnitud::Corriente, "corriente de salida"),
    (0x8d, Magnitud::Temperatura, "temperatura 1"),
    (0x8e, Magnitud::Temperatura, "temperatura 2"),
    (0x8f, Magnitud::Temperatura, "temperatura 3"),
    (0x90, Magnitud::Giro, "ventilador"),
    (0x96, Magnitud::Potencia, "potencia de salida"),
    (0x97, Magnitud::Potencia, "potencia de entrada"),
];

struct Sensores {
    bus: Box<dyn AparatoI2c>,
    tipo: u64,
    canales: Vec<(String, Magnitud, u8)>,
    /// Exponente de VOUT de PMBus.
    exponente: Option<i32>,
    /// El registro de configuración como estaba, si se cambió.
    configuracion: Option<u8>,
    ausencias: u8,
    diario: Diario,
}

/// LINEAR11 en milésimas (o unidades si `por` es 1).
fn linear11(v: u16, por: i64) -> i64 {
    let exponente = i32::from((v as i16) >> 11);
    let mantisa = i64::from(((v << 5) as i16) >> 5);
    escalar(mantisa.saturating_mul(por), exponente)
}

fn escalar(v: i64, exponente: i32) -> i64 {
    if exponente >= 0 { v.saturating_mul(1i64 << exponente.min(30)) } else { v >> (-exponente).min(62) }
}

impl Sensores {
    /// Lee `n` bytes desde un registro, contando las ausencias.
    fn pedir(&mut self, registro: u8, destino: &mut [u8]) -> Result<(), Fallo> {
        let r = self.bus.pedir(&[registro], destino, PLAZO);
        match &r {
            Ok(()) => self.ausencias = 0,
            Err(f) if f.causa == Causa::Ausente => self.ausencias = self.ausencias.saturating_add(1),
            Err(_) => {}
        }
        r.map_err(|f| f.en(&format!("al leer el registro {:#04x}", registro)))
    }

    /// Palabra con el byte alto primero (los sensores de temperatura).
    fn palabra(&mut self, registro: u8) -> Result<u16, Fallo> {
        let mut b = [0u8; 2];
        self.pedir(registro, &mut b)?;
        Ok(u16::from_be_bytes(b))
    }

    /// Palabra con el byte bajo primero (SMBus, PMBus, SPD5118).
    fn palabra_smbus(&mut self, registro: u8) -> Result<u16, Fallo> {
        let mut b = [0u8; 2];
        self.pedir(registro, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn preparar(&mut self) -> Result<(), Fallo> {
        match self.tipo {
            LM75 => {
                let mut c = [0u8];
                self.pedir(0x01, &mut c)?;
                // Apagado: se enciende.
                if c[0] & 0x01 != 0 {
                    self.bus.escribir_registro(0x01, c[0] & !0x01, PLAZO)?;
                    self.configuracion = Some(c[0]);
                }
                self.canales.push((String::from("temperatura"), Magnitud::Temperatura, 0x00));
            }
            ADT => {
                let mut c = [0u8];
                self.pedir(0x03, &mut c)?;
                // Conversión continua (bits 5-6 a 0) y 16 bits (bit 7).
                let quiere = c[0] & !0x60 | 0x80;
                if quiere != c[0] {
                    self.bus.escribir_registro(0x03, quiere, PLAZO)?;
                    self.configuracion = Some(c[0]);
                }
                self.canales.push((String::from("temperatura"), Magnitud::Temperatura, 0x00));
            }
            JC42 => {
                let (cap, cfg, fabricante) = (self.palabra(0x00)?, self.palabra(0x01)?, self.palabra(0x06)?);
                if cap & 0xff00 != 0 || cfg & 0xf820 != 0 || fabricante == 0xffff || fabricante == 0 {
                    return Err(Fallo::protocolo(&format!(
                        "no parece un sensor JC-42.4: capacidades {:#06x}, configuración {:#06x}, fabricante {:#06x}",
                        cap, cfg, fabricante
                    )));
                }
                if cfg & 0x0100 != 0 {
                    return Err(Fallo::nuevo(Causa::Rechazado, "el sensor de la memoria está apagado"));
                }
                self.canales.push((String::from("temperatura de la memoria"), Magnitud::Temperatura, 0x05));
            }
            SPD5118 => {
                let tipo = self.palabra(0x00)?;
                if tipo != 0x5118 {
                    return Err(Fallo::protocolo(&format!("el tipo del concentrador SPD es {:#06x}, no 0x5118", tipo)));
                }
                let (mut capacidad, mut cfg) = ([0u8], [0u8]);
                self.pedir(0x05, &mut capacidad)?;
                self.pedir(0x1a, &mut cfg)?;
                if capacidad[0] & 0x02 == 0 {
                    return Err(Fallo::no_soportado("la temperatura: este módulo de memoria no trae sensor"));
                }
                if cfg[0] & 0x01 != 0 {
                    return Err(Fallo::nuevo(Causa::Rechazado, "el firmware dejó apagado el sensor de la memoria"));
                }
                self.canales.push((String::from("temperatura de la memoria"), Magnitud::Temperatura, 0x31));
            }
            _ => {
                // La página 0, si tiene páginas.
                if let Err(f) = self.bus.escribir_registro(PM_PAGINA, 0, PLAZO) {
                    self.diario.anotar(format!("sin selección de página: {}", f));
                }
                let mut modo = [0u8];
                if self.pedir(PM_VOUT_MODE, &mut modo).is_ok() {
                    if modo[0] >> 5 == 0 {
                        self.exponente = Some(i32::from(((modo[0] << 3) as i8) >> 3));
                    } else {
                        self.diario.avisar(format!("VOUT_MODE {:#04x}: formato directo o VID, la salida no se lee", modo[0]));
                    }
                }
                for (registro, magnitud, nombre) in PM_LECTURAS {
                    if registro == 0x8b && self.exponente.is_none() {
                        continue;
                    }
                    // Las que no existen no se reconocen o dan todo unos.
                    if self.palabra_smbus(registro).is_ok_and(|v| v != 0xffff) {
                        self.canales.push((String::from(nombre), magnitud, registro));
                    }
                }
                self.ausencias = 0;
                if self.canales.is_empty() {
                    return Err(Fallo::protocolo("no contestó ninguna lectura de PMBus"));
                }
            }
        }
        Ok(())
    }

    fn medir(&mut self, registro: u8, magnitud: Magnitud) -> Result<Sensor, Fallo> {
        let mut s = Sensor { magnitud, ..Sensor::default() };
        match self.tipo {
            LM75 | ADT => {
                // En 16 bits (ADT) y en LM75 los bits sin usar leen 0.
                let v = self.palabra(registro)? as i16;
                s.valor = Some(i64::from(v) * 1000 / 256);
                if self.tipo == ADT {
                    s.valor = Some(i64::from(v) * 1000 / 128);
                    s.maximo = Some(i64::from(self.palabra(0x04)? as i16) * 1000 / 128);
                    s.minimo = Some(i64::from(self.palabra(0x06)? as i16) * 1000 / 128);
                    s.critico = Some(i64::from(self.palabra(0x08)? as i16) * 1000 / 128);
                } else {
                    s.maximo = Some(i64::from(self.palabra(0x03)? as i16) * 1000 / 256);
                }
                s.alarma = s.maximo.zip(s.valor).is_some_and(|(m, v)| v >= m);
            }
            JC42 => {
                // Signo en el bit 12, 1/16 de grado.
                let grados = |v: u16| i64::from(((v << 3) as i16) >> 3) * 125 / 2;
                let v = self.palabra(registro)?;
                s.valor = Some(grados(v));
                s.alarma = v & 0xe000 != 0;
                s.maximo = Some(grados(self.palabra(0x02)?));
                s.minimo = Some(grados(self.palabra(0x03)?));
                s.critico = Some(grados(self.palabra(0x04)?));
            }
            SPD5118 => {
                // Once bits con signo desde el bit 2, en cuartos de grado.
                let grados = |v: u16| i64::from(((v << 3) as i16) >> 5) * 250;
                s.valor = Some(grados(self.palabra_smbus(registro)?));
                s.maximo = Some(grados(self.palabra_smbus(0x1c)?));
                s.minimo = Some(grados(self.palabra_smbus(0x1e)?));
                s.critico = Some(grados(self.palabra_smbus(0x20)?));
                let mut estado = [0u8];
                self.pedir(0x33, &mut estado)?;
                s.alarma = estado[0] & 0x0f != 0;
            }
            _ => {
                let v = self.palabra_smbus(registro)?;
                s.valor = Some(match (registro, magnitud) {
                    (0x8b, _) => escalar(i64::from(v) * 1000, self.exponente.unwrap_or(0)),
                    (_, Magnitud::Giro) => linear11(v, 1),
                    _ => linear11(v, 1000),
                });
                s.alarma = self.palabra_smbus(PM_ESTADO).is_ok_and(|e| e != 0);
            }
        }
        Ok(s)
    }

    fn devolver(&mut self) -> Result<(), Fallo> {
        let registro = if self.tipo == ADT { 0x03 } else { 0x01 };
        match self.configuracion {
            Some(c) => self.bus.escribir_registro(registro, c, PLAZO),
            None => Ok(()),
        }
    }
}

impl Drop for Sensores {
    fn drop(&mut self) {
        if let Err(f) = self.devolver() {
            self.diario.avisar(format!("no se devolvió la configuración: {}", f));
        }
    }
}

impl Comun for Sensores {
    fn describir(&self) -> String {
        format!("sensor I²C en {:#04x}: {} lecturas\n", self.bus.direccion(), self.canales.len())
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausencias >= AUSENCIAS
    }

    fn suspender(&mut self) -> Vec<String> {
        // Como estaba, que es el modo de menos consumo que eligió el firmware.
        match self.devolver() {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("no se devolvió la configuración: {}", f)],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.canales.clear();
        self.configuracion = None;
        self.ausencias = 0;
        self.preparar()?;
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorPlataforma for Sensores {
    fn partes(&self) -> Vec<Parte> {
        self.canales
            .iter()
            .enumerate()
            .map(|(i, c)| Parte { id: i as IdParte, clase: Clase::Sensor, nombre: c.0.clone(), ruta: String::new() })
            .collect()
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        let Some(&(_, magnitud, registro)) = self.canales.get(usize::from(parte)) else {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        };
        Ok(Lectura::Sensor(self.medir(registro, magnitud)?))
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, dato, diario, .. } = contexto;
    let AparatoModulo::I2c(bus) = aparato else {
        return Err(Fallo::nuevo(Causa::Argumento, "este controlador es de un aparato I²C"));
    };
    let mut s = Sensores { bus, tipo: dato, canales: Vec::new(), exponente: None, configuracion: None, ausencias: 0, diario };
    s.preparar()?;
    Ok(Box::new(s))
}
