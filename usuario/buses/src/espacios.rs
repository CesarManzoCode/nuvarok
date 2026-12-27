//! Lo que el AML hace por un bus: los espacios de operación GeneralPurposeIo y
//! GenericSerialBus. Un hilo por espacio y controlador, que termina cuando el
//! controlador suelta su aparato del ACPI.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::gpio::Tiro;
use controlador::buses::i2c::{BusI2c, Tramo};
use controlador::buses::serie::PuertoSerie;
use controlador::buses::spi::{BusSpi, Tramo as TramoSpi};
use controlador::remoto::{Compuerta, Prestado};
use controlador::{Causa, Con, Fallo, espera};
use nv::acpi::recursos::{BusSerie, Recurso, recursos};
use nv::acpi::{Acceso, AparatoAcpi, Atencion, espacio, operacion_espacio};
use nv::interfaz::PLAZO_INFINITO;
use nv::{Error, eprintln};

use crate::hijos::{modo_serie, modo_spi};
use crate::lineas::Tomadas;

const PILA: usize = 256 * 1024;
/// El núcleo espera 3 s a quien atiende (`PLAZO_ESPACIO_NS`).
const PLAZO_MS: u32 = 2_000;
/// Un bloque de SMBus con su cuenta.
const BLOQUE: usize = 33;
/// El búfer de una transacción SMBus: estado, largo y 32 bytes.
const BUFER: usize = 34;

/// AccessAttrib de un campo de GenericSerialBus.
mod atributo {
    pub const RAPIDA: u32 = 0x02;
    pub const ENVIAR_RECIBIR: u32 = 0x04;
    pub const BYTE: u32 = 0x06;
    pub const PALABRA: u32 = 0x08;
    pub const BLOQUE: u32 = 0x0a;
    pub const BYTES: u32 = 0x0b;
    pub const LLAMADA: u32 = 0x0c;
    pub const LLAMADA_BLOQUE: u32 = 0x0d;
    pub const CRUDO: u32 = 0x0e;
    pub const CRUDO_IDA_Y_VUELTA: u32 = 0x0f;
}

/// Estados de una transacción: el primer byte del búfer.
mod estado {
    pub const BIEN: u8 = 0x00;
    pub const FALLO: u8 = 0x07;
    pub const SIN_ACK: u8 = 0x10;
    pub const PLAZO: u8 = 0x18;
    pub const NO_SOPORTADO: u8 = 0x19;
    pub const OCUPADO: u8 = 0x1a;
}

type Atender = Box<dyn FnMut(&Acceso) -> Result<(u64, Vec<u8>), Error> + Send>;

fn empezar(nombre: String, atencion: Atencion, compuerta: Arc<Compuerta>, mut hacer: Atender) -> Result<(), Fallo> {
    let quien = nombre.clone();
    let cuerpo = move || -> i64 {
        loop {
            let acceso = match atencion.esperar(PLAZO_INFINITO) {
                Ok(a) => a,
                Err(Error::Interrumpido | Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => return 0,
                Err(e) => {
                    eprintln!("buses: {}: se dejó de atender al AML: {} ({:?})", quien, e.nombre(), e);
                    return -(e as i64);
                }
            };
            let r = match compuerta.pasar() {
                Ok(()) => hacer(&acceso),
                Err(f) => Err(f.error()),
            };
            let respuesta = match &r {
                Ok((valor, datos)) => Ok((*valor, &datos[..])),
                Err(e) => Err(*e),
            };
            if let Err(e) = atencion.responder(&acceso, respuesta)
                && e != Error::ParCerrado
            {
                eprintln!("buses: {}: no se pudo contestar a {}: {} ({:?})", quien, acceso.dueno, e.nombre(), e);
            }
        }
    };
    nv::hilo::crear(&nombre, PILA, Box::new(cuerpo)).map(nv::hilo::HiloUnido::desprender).con("HiloCrear para un espacio del ACPI")
}

// --- GeneralPurposeIo -----------------------------------------------------------------------

pub(crate) fn atender_gpio(aparato: &AparatoAcpi, lineas: Arc<Tomadas>, compuerta: Arc<Compuerta>) -> Result<(), Fallo> {
    let atencion = aparato.atender_espacio(espacio::GPIO).con("AcpiEspacioAtender (GPIO)")?;
    let hacer: Atender = Box::new(move |a: &Acceso| {
        gpio(a, &lineas).map(|v| (v, Vec::new())).map_err(|f| {
            eprintln!("buses: {}: el AML de {} no pudo usar sus líneas: {}", lineas.gpio.nombre(), a.dueno, f);
            f.error()
        })
    });
    empezar(format!("aml gpio {}", aparato.ruta()), atencion, compuerta, hacer)
}

fn gpio(a: &Acceso, lineas: &Tomadas) -> Result<u64, Fallo> {
    let (pines, entrada, salida) = match recursos(&a.conexion).next() {
        Some(Ok(Recurso::GpioEs { pines, restriccion, .. })) => (pines, restriccion == 1, restriccion == 2),
        Some(Ok(Recurso::GpioInterrupcion { pines, .. })) => (pines, true, false),
        _ => return Err(Fallo::protocolo("la conexión no es de unas líneas GPIO")),
    };
    let escribir = a.operacion == operacion_espacio::ESCRIBIR;
    if escribir && entrada {
        return Err(Fallo::nuevo(Causa::Argumento, "escribe en unas líneas que son solo de entrada"));
    }
    let primero = usize::try_from(a.direccion).map_err(|_| Fallo::protocolo("un pin imposible"))?;
    let mut valor = 0u64;
    for n in 0..a.bits.min(64) {
        let pin = primero.checked_add(n as usize).and_then(|i| pines.obtener(i));
        let pin = pin.ok_or_else(|| Fallo::protocolo("el campo pasa de los pines de su conexión"))?;
        let (linea, nueva) = lineas.linea(pin)?;
        let l = linea.tomar();
        if escribir {
            l.escribir(a.valor >> n & 1 != 0)?;
        } else {
            // La que ya usa otro (una interrupción) se lee como está; una de salida
            // o sin restricción se deja como la puso el firmware.
            if nueva && entrada && !salida {
                l.entrada(Tiro::Igual)?;
            }
            valor |= u64::from(l.leer()?) << n;
        }
    }
    Ok(valor)
}

// --- GenericSerialBus -------------------------------------------------------------------------

/// Los buses serie que ofrece un controlador.
#[derive(Default)]
pub(crate) struct Series {
    pub i2c: Vec<Arc<dyn BusI2c>>,
    pub spi: Vec<Arc<dyn BusSpi>>,
    pub serie: Vec<Prestado<Box<dyn PuertoSerie>>>,
}

impl Series {
    pub fn vacio(&self) -> bool {
        self.i2c.is_empty() && self.spi.is_empty() && self.serie.is_empty()
    }
}

pub(crate) fn atender_series(aparato: &AparatoAcpi, series: Series, compuerta: Arc<Compuerta>) -> Result<(), Fallo> {
    let atencion = aparato.atender_espacio(espacio::BUS_SERIE).con("AcpiEspacioAtender (bus serie)")?;
    let hacer: Atender = Box::new(move |a: &Acceso| {
        let mut b = Vec::with_capacity(BUFER);
        match serie(a, &series) {
            Ok(datos) => {
                b.push(estado::BIEN);
                b.push(datos.len().min(usize::from(u8::MAX)) as u8);
                b.extend_from_slice(&datos);
            }
            Err(f) => {
                // Que un aparato no conteste es parte de lo que el AML espera ver.
                if f.causa != Causa::Rechazado {
                    eprintln!("buses: la transacción del AML de {} falló: {}", a.dueno, f);
                }
                b.push(match f.causa {
                    Causa::Rechazado => estado::SIN_ACK,
                    Causa::PlazoVencido => estado::PLAZO,
                    Causa::NoSoportado => estado::NO_SOPORTADO,
                    Causa::Lleno => estado::OCUPADO,
                    _ => estado::FALLO,
                });
                b.push(0);
            }
        }
        // El AML crea sus campos sobre el búfer entero.
        b.resize(b.len().max(BUFER), 0);
        Ok((0, b))
    });
    empezar(format!("aml serie {}", aparato.ruta()), atencion, compuerta, hacer)
}

fn no_hay(que: &str) -> Fallo {
    Fallo::no_soportado(&format!("un campo de {} en este controlador", que))
}

fn serie(a: &Acceso, series: &Series) -> Result<Vec<u8>, Fallo> {
    let conexion = recursos(&a.conexion).next();
    let Some(Ok(Recurso::Serie { bus, origen, .. })) = conexion else {
        return Err(Fallo::protocolo("la conexión no es de un bus serie"));
    };
    let cual = usize::from(origen.map_or(0, |o| o.indice));
    match bus {
        BusSerie::I2c { diez_bits, velocidad_hz, direccion } => {
            let b = series.i2c.get(cual).ok_or_else(|| no_hay("I²C"))?;
            let r = i2c(a, &mut |t: &mut [Tramo<'_>]| b.transferir(direccion, diez_bits, velocidad_hz, t, PLAZO_MS));
            if r.as_ref().is_err_and(|f| f.causa == Causa::PlazoVencido)
                && let Err(f) = b.recuperar()
            {
                eprintln!("buses: {}: no se pudo recuperar el bus: {}", b.nombre(), f);
            }
            r
        }
        BusSerie::Spi { .. } => {
            let b = series.spi.get(cual).ok_or_else(|| no_hay("SPI"))?;
            let (seleccion, modo) = modo_spi(&bus, &**b)?;
            let (envia, mut recibe) = crudo(a)?;
            let mut tramos = Vec::new();
            if !envia.is_empty() {
                tramos.push(TramoSpi::Escribir(envia));
            }
            if !recibe.is_empty() {
                tramos.push(TramoSpi::Leer(&mut recibe));
            }
            b.transferir(seleccion, &modo, &mut tramos, PLAZO_MS)?;
            drop(tramos);
            Ok(recibe)
        }
        BusSerie::Uart { .. } => {
            let p = series.serie.get(cual).ok_or_else(|| no_hay("puerto serie"))?;
            let modo = modo_serie(&bus)?;
            let (envia, mut recibe) = crudo(a)?;
            let mut p = p.tomar();
            if p.modo() != modo {
                p.fijar_modo(modo)?;
            }
            if !envia.is_empty() {
                p.escribir(envia, PLAZO_MS)?;
            }
            let mut hay = 0;
            let mut vueltas = 0;
            while hay < recibe.len() {
                match p.leer(&mut recibe[hay..])? {
                    0 if vueltas >= PLAZO_MS => return Err(Fallo::plazo("el puerto serie")),
                    0 => {
                        espera::pausa_ms(1);
                        vueltas += 1;
                    }
                    n => hay = hay.saturating_add(n),
                }
            }
            Ok(recibe)
        }
        _ => Err(no_hay("un bus que no se conoce")),
    }
}

/// Lo que mandó el AML, sin el estado ni el largo.
fn enviados(a: &Acceso, cuantos: usize) -> Result<&[u8], Fallo> {
    a.datos.get(2..).and_then(|d| d.get(..cuantos)).ok_or_else(|| Fallo::protocolo(format!("el búfer no trae {} bytes que mandar", cuantos)))
}

/// Un acceso sin protocolo: qué se manda y dónde se recibe.
fn crudo(a: &Acceso) -> Result<(&[u8], Vec<u8>), Fallo> {
    let n = a.largo_acceso as usize;
    let recibir = a.operacion == operacion_espacio::RECIBIR;
    match a.atributo {
        atributo::CRUDO if recibir => Ok((&[][..], alloc::vec![0; n])),
        atributo::CRUDO => Ok((enviados(a, n)?, Vec::new())),
        atributo::CRUDO_IDA_Y_VUELTA => {
            let cuantos = usize::from(a.datos.get(1).copied().unwrap_or(0));
            Ok((enviados(a, cuantos)?, alloc::vec![0; n]))
        }
        otro => Err(Fallo::no_soportado(&format!("el protocolo {:#x} fuera de I²C", otro))),
    }
}

/// Un acceso con los protocolos de SMBus sobre I²C.
fn i2c(a: &Acceso, hacer: &mut dyn FnMut(&mut [Tramo<'_>]) -> Result<(), Fallo>) -> Result<Vec<u8>, Fallo> {
    let recibir = a.operacion == operacion_espacio::RECIBIR;
    let orden = a.direccion as u8;
    let mut leer = |antes: &[u8], cuantos: usize| -> Result<Vec<u8>, Fallo> {
        let mut b = alloc::vec![0u8; cuantos];
        if antes.is_empty() {
            hacer(&mut [Tramo::Leer(&mut b)])?;
        } else {
            hacer(&mut [Tramo::Escribir(antes), Tramo::Leer(&mut b)])?;
        }
        Ok(b)
    };
    let con_orden = |datos: &[u8]| {
        let mut b = alloc::vec![orden];
        b.extend_from_slice(datos);
        b
    };
    // Un bloque trae primero su cuenta, de 1 a 32.
    let sin_cuenta = |mut b: Vec<u8>| -> Result<Vec<u8>, Fallo> {
        let n = usize::from(b.first().copied().unwrap_or(0));
        if n == 0 || n >= BLOQUE {
            return Err(Fallo::protocolo(format!("el aparato anuncia un bloque de {} bytes", n)));
        }
        b.truncate(n + 1);
        b.remove(0);
        Ok(b)
    };
    let bloque = || -> Result<Vec<u8>, Fallo> {
        let n = usize::from(a.datos.get(1).copied().unwrap_or(0));
        if n == 0 || n >= BLOQUE {
            return Err(Fallo::protocolo(format!("el AML manda un bloque de {} bytes", n)));
        }
        let mut b = alloc::vec![orden, n as u8];
        b.extend_from_slice(enviados(a, n)?);
        Ok(b)
    };
    let n = a.largo_acceso as usize;
    let escrito = match a.atributo {
        atributo::RAPIDA if recibir => return leer(&[], 0),
        atributo::ENVIAR_RECIBIR if recibir => return leer(&[], 1),
        atributo::BYTE if recibir => return leer(&[orden], 1),
        atributo::PALABRA if recibir => return leer(&[orden], 2),
        atributo::BLOQUE if recibir => return sin_cuenta(leer(&[orden], BLOQUE)?),
        atributo::BYTES if recibir => return leer(&[orden], n),
        atributo::CRUDO if recibir => return leer(&[], n),
        atributo::LLAMADA => return leer(&con_orden(enviados(a, 2)?), 2),
        atributo::LLAMADA_BLOQUE => return sin_cuenta(leer(&bloque()?, BLOQUE)?),
        atributo::CRUDO_IDA_Y_VUELTA => {
            let (envia, recibe) = crudo(a)?;
            return leer(envia, recibe.len());
        }
        atributo::RAPIDA => Vec::new(),
        atributo::ENVIAR_RECIBIR => enviados(a, 1)?.to_vec(),
        atributo::BYTE => con_orden(enviados(a, 1)?),
        atributo::PALABRA => con_orden(enviados(a, 2)?),
        atributo::BLOQUE => bloque()?,
        atributo::BYTES => con_orden(enviados(a, n)?),
        atributo::CRUDO => enviados(a, n)?.to_vec(),
        otro => return Err(Fallo::no_soportado(&format!("el protocolo {:#x} de GenericSerialBus", otro))),
    };
    hacer(&mut [Tramo::Escribir(&escrito)])?;
    Ok(Vec::new())
}
