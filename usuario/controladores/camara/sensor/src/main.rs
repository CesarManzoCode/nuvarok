//! Los sensores de imagen por I²C de los portátiles con receptor CSI-2 en el
//! procesador. Lo que el sensor no dice de sí (a qué puerto va, cuántos carriles,
//! dónde está montado) lo dice el ACPI: `SSDB`, `_PLD` y `_DEP`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use comun_sensores_camara::{Placa, SensorI2c, TipoMotor, Vcm, por_hid};
use controlador::buses::acpi::{AparatoAcpi, Recurso, Valor};
use controlador::buses::i2c::AparatoI2c;
use controlador::familias::camara::{Camara, ControladorCamara, MotorEnfoque, Posicion, Sensor};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::remoto::acpi::{candidatas, normal};
use controlador::{AparatoModulo, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-camara-sensor",
    familia: Camara,
    reglas: &[
        Regla::acpi("INT3474"), Regla::acpi("INT33BE"), Regla::acpi("OVTI5693"), Regla::acpi("INT347A"),
        Regla::acpi("OVTID858"), Regla::acpi("INT3479"), Regla::acpi("OVTI5675"), Regla::acpi("OVTI9734"),
        Regla::acpi("OVTI01A0"), Regla::acpi("OVTI01AB"), Regla::acpi("OVTI02C1"), Regla::acpi("OVTI02E1"),
        Regla::acpi("OVTI08F4"), Regla::acpi("OVTI08D1"), Regla::acpi("INT347E"), Regla::acpi("OVTI2680"), Regla::acpi("INT3537"),
        Regla::acpi("INT3478"), Regla::acpi("SONY258A"), Regla::acpi("SONY319A"), Regla::acpi("SONY355A"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

/// La tabla `SSDB` de Intel, hasta la frecuencia del reloj.
const SSDB_PUERTO: usize = 28;
const SSDB_MOTOR: usize = 79;
const SSDB_CARRILES: usize = 29;
const SSDB_ROTACION: usize = 84;
const SSDB_RELOJ: usize = 86;
const SSDB_LARGO: usize = SSDB_RELOJ + 4;

/// En qué cara del equipo está, según `_PLD`: los bits 67 a 69 (4 delante, 5
/// detrás).
fn posicion(acpi: &dyn AparatoAcpi) -> Posicion {
    let valor = match acpi.evaluar("_PLD", &[]) {
        Ok(v) => v,
        Err(_) => return Posicion::Desconocida,
    };
    let bytes = match &valor {
        Valor::Paquete(p) => match p.first() {
            Some(Valor::Bytes(b)) => b.as_slice(),
            _ => return Posicion::Desconocida,
        },
        Valor::Bytes(b) => b.as_slice(),
        _ => return Posicion::Desconocida,
    };
    match bytes.get(8).map(|b| (b >> 3) & 7) {
        Some(4) => Posicion::Frontal,
        Some(5) => Posicion::Trasera,
        Some(_) => Posicion::Externa,
        None => Posicion::Desconocida,
    }
}

/// Las rutas que nombra `_DEP`, con todos los sitios donde pueden estar.
fn depende(acpi: &dyn AparatoAcpi, ruta: &str, diario: &mut Diario) -> Vec<String> {
    let mut salida = Vec::new();
    match acpi.evaluar("_DEP", &[]) {
        Ok(Valor::Paquete(p)) => {
            for v in p {
                if let Valor::Referencia(r) | Valor::Texto(r) = v {
                    salida.append(&mut candidatas(ruta, &r));
                }
            }
        }
        Ok(v) => diario.avisar(format!("_DEP no es una lista: {v:?}")),
        Err(f) => diario.avisar(format!("sin _DEP: {f}")),
    }
    salida
}

fn placa(acpi: &dyn AparatoAcpi, diario: &mut Diario) -> Result<Placa, Fallo> {
    let ssdb = match acpi.evaluar("SSDB", &[])? {
        Valor::Bytes(b) if b.len() >= SSDB_LARGO => b,
        v => return Err(Fallo::protocolo(format!("SSDB no es la tabla que se espera: {v:?}"))),
    };
    let byte = |i: usize| ssdb.get(i).copied().unwrap_or(0);
    let reloj = u32::from_le_bytes([byte(SSDB_RELOJ), byte(SSDB_RELOJ + 1), byte(SSDB_RELOJ + 2), byte(SSDB_RELOJ + 3)]);
    let ruta = normal(&acpi.ruta());
    let rotacion = match byte(SSDB_ROTACION) {
        0 => 0,
        1 => 180,
        g => {
            diario.avisar(format!("rotación desconocida en SSDB ({g}); se toma 0"));
            0
        }
    };
    Ok(Placa {
        depende: depende(acpi, &ruta, diario),
        ruta,
        puerto: byte(SSDB_PUERTO),
        carriles: byte(SSDB_CARRILES),
        posicion: posicion(acpi),
        rotacion,
        reloj_hz: reloj,
        hid: acpi.hid(),
    })
}

/// El ACPI pone el motor de enfoque como la segunda conexión de I²C del sensor.
const CONEXION_DEL_MOTOR: usize = 1;

struct Camaras {
    sensor: SensorI2c,
    diario: Diario,
}

struct Enfoque {
    motor: Vcm,
    diario: Diario,
}

/// Cuál de las conexiones de I²C de su aparato del ACPI es esta.
fn conexion(acpi: &dyn AparatoAcpi, direccion: u16, diario: &mut Diario) -> usize {
    match acpi.recursos() {
        Ok(r) => r
            .iter()
            .filter_map(|r| match r {
                Recurso::I2c { direccion, .. } => Some(*direccion),
                _ => None,
            })
            .position(|d| d == direccion)
            .unwrap_or(0),
        Err(f) => {
            diario.avisar(format!("sin la lista de conexiones: {f}"));
            0
        }
    }
}

fn motor(bus: Box<dyn AparatoI2c>, numero: usize, mut diario: Diario) -> Result<Box<dyn ControladorCamara>, Fallo> {
    let (tipo, ruta) = {
        let acpi = bus.acpi().ok_or_else(|| Fallo::protocolo("el sensor no tiene su aparato del ACPI"))?;
        let ssdb = match acpi.evaluar("SSDB", &[])? {
            Valor::Bytes(b) if b.len() >= SSDB_LARGO => b,
            v => return Err(Fallo::protocolo(format!("SSDB no es la tabla que se espera: {v:?}"))),
        };
        let n = ssdb.get(SSDB_MOTOR).copied().unwrap_or(0);
        if numero != CONEXION_DEL_MOTOR || n == 0 {
            return Err(Fallo::no_soportado(&format!("la conexión {numero} de un sensor de cámara (su memoria de calibración)")));
        }
        let tipo = TipoMotor::de_ssdb(n).ok_or_else(|| Fallo::no_soportado(&format!("el motor de enfoque de tipo {n} de SSDB")))?;
        (tipo, normal(&acpi.ruta()))
    };
    diario.anotar(format!("motor de enfoque {tipo:?} de {ruta}"));
    Ok(Box::new(Enfoque { motor: Vcm::nuevo(bus, tipo, ruta), diario }))
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorCamara>, Fallo> {
    let Contexto { aparato, mut diario, .. } = contexto;
    let AparatoModulo::I2c(bus) = aparato else {
        return Err(Fallo::no_soportado("un sensor de cámara que no cuelga de I²C"));
    };
    let numero = match bus.acpi() {
        Some(acpi) => conexion(acpi, bus.direccion(), &mut diario),
        None => 0,
    };
    if numero != 0 {
        return motor(bus, numero, diario);
    }
    let (modelo, placa) = {
        let acpi = bus.acpi().ok_or_else(|| Fallo::protocolo("el sensor no tiene su aparato del ACPI"))?;
        let hid = acpi.hid();
        let modelo = por_hid(&hid)
            .or_else(|| acpi.cid().iter().find_map(|c| por_hid(c)))
            .ok_or_else(|| Fallo::no_soportado(&format!("el sensor {hid}")))?;
        (modelo, placa(acpi, &mut diario)?)
    };
    diario.anotar(format!(
        "{} en {}: puerto CSI-2 {}, {} carriles, reloj {} Hz; depende de {:?}",
        modelo.nombre, placa.ruta, placa.puerto, placa.carriles, placa.reloj_hz, placa.depende
    ));
    let sensor = SensorI2c::nuevo(bus, modelo, placa)?;
    Ok(Box::new(Camaras { sensor, diario }))
}

impl Comun for Camaras {
    fn describir(&self) -> String {
        self.sensor.describir()
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().iter().map(ToString::to_string).collect()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        self.sensor.apagar();
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // Nada que rehacer: cada captura lo configura desde cero.
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorCamara for Camaras {
    fn como_sensor(&mut self) -> Option<&mut dyn Sensor> {
        Some(&mut self.sensor)
    }
}

impl Comun for Enfoque {
    fn describir(&self) -> String {
        self.motor.describir()
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().iter().map(ToString::to_string).collect()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        self.motor.apagar();
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // Nada que rehacer: cada captura lo prepara desde cero.
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorCamara for Enfoque {
    fn como_motor(&mut self) -> Option<&mut dyn MotorEnfoque> {
        Some(&mut self.motor)
    }
}
