//! TPM 1.2 y 2.0: por la interfaz FIFO (TIS) en memoria, SPI o I²C, y por CRB
//! (TCG «PC Client Platform TPM Profile», «TPM Interface Specification» y
//! «ACPI Specification»; órdenes de las bibliotecas de TPM 1.2 y 2.0).
//!
//! El módulo lleva las órdenes de quien las pide y devuelve la respuesta entera.
//! Por su cuenta solo arranca el TPM si el firmware no lo hizo, lo prueba, lee
//! quién es y le avisa antes de dormir.

#![no_std]
#![no_main]

extern crate alloc;

mod crb;
mod fifo;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::concesion::AcpiConcedido;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, IdParte, InfoTpm, Lectura, Orden, Parte, Plataforma, Respuesta, VersionTpm,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Causa, Contexto, Fallo, Regla, espera};

use crb::Crb;
use fifo::{PorI2c, PorMemoria, PorSpi, Tis};

controlador::modulo! {
    nombre: "ctl-plataforma-tpm",
    familia: Plataforma,
    reglas: &[
        Regla::otro("acpi-concedido", "MSFT0101"),
        Regla::otro("acpi-concedido", "PNP0C31"),
        Regla::acpi("SMO0768"),
        Regla::acpi("tcg,tpm_tis-spi"),
        Regla::acpi("infineon,slb9670"),
        Regla::acpi("st,st33htpm-spi"),
        Regla::acpi("atmel,attpm20p"),
        Regla::acpi("tcg,tpm-tis-i2c"),
        Regla::acpi("infineon,slb9673"),
        Regla::acpi("nuvoton,npct75x"),
        Regla::acpi("st,st33ktpm2xi2c"),
    ],
    firmware: &[],
    iniciar: iniciar,
}

/// Etiqueta, largo y código.
pub const CABECERA: usize = 10;
/// La orden o respuesta más larga que se lleva.
pub const MAXIMO: usize = 4096;

/// La localidad 0 de la interfaz por memoria.
const BASE_TIS: u64 = 0xfed4_0000;
/// El método de arranque de la tabla `TPM2` que es la interfaz FIFO.
const TIS_POR_MEMORIA: u32 = 6;

/// Plazos de las órdenes (ms): las propias, la autoprueba y las de quien pide,
/// que pueden generar claves.
const CORTA: u64 = 4000;
const AUTOPRUEBA: u64 = 120_000;
const DE_CLIENTE: u64 = 300_000;
/// Veces que se repite una orden que el TPM pide repetir, doblando la pausa.
const REPETICIONES: u32 = 7;
const PRIMERA_PAUSA_MS: u64 = 20;

/// TPM 2.0.
const SIN_SESIONES: u16 = 0x8001;
const CC_AUTOPRUEBA: u32 = 0x143;
const CC_ARRANCAR: u32 = 0x144;
const CC_APAGAR: u32 = 0x145;
const CC_CAPACIDAD: u32 = 0x17a;
const SU_LIMPIO: [u8; 2] = [0, 0];
const SU_ESTADO: [u8; 2] = [0, 1];
const CAP_PROPIEDADES: u32 = 6;
const PT_FABRICANTE: u32 = 0x105;
const PT_FIRMWARE_1: u32 = 0x10b;
const PT_FIRMWARE_2: u32 = 0x10c;
const PT_CUANTAS_ORDENES: u32 = 0x129;
const RC_SIN_ARRANCAR: u32 = 0x100;
const RC_PROBANDO: u32 = 0x90a;
const RC_REPETIR: u32 = 0x922;

/// TPM 1.2.
const PIDE_1: u16 = 193;
const ORD_CAPACIDAD: u32 = 101;
const ORD_AUTOPRUEBA: u32 = 83;
const ORD_GUARDAR: u32 = 152;
const ORD_ARRANCAR: u32 = 153;
const ARRANQUE_LIMPIO: [u8; 2] = [0, 1];
const CAP_PROPIEDAD: u32 = 5;
const PROP_FABRICANTE: u32 = 0x103;
const CAP_VERSION: u32 = 0x1a;
const ERR_SIN_ARRANCAR: u32 = 38;
const ERR_DESACTIVADO: u32 = 6;
const ERR_DESHABILITADO: u32 = 7;
const AVISO_REPETIR: u32 = 0x800;
const AVISO_PROBANDO: u32 = 0x802;

enum Transporte {
    Tis(Tis),
    Crb(Crb),
}

impl Transporte {
    fn transmitir(&self, orden: &[u8], duracion_ms: u64) -> Result<Vec<u8>, Fallo> {
        match self {
            Transporte::Tis(t) => t.transmitir(orden, duracion_ms),
            Transporte::Crb(c) => c.transmitir(orden, duracion_ms),
        }
    }

    fn responde(&self) -> bool {
        match self {
            Transporte::Tis(t) => t.palabra(fifo::DID_VID).is_ok_and(|v| v != 0 && v != u32::MAX),
            Transporte::Crb(c) => c.responde(),
        }
    }
}

fn armar(etiqueta: u16, codigo: u32, cuerpo: &[u8]) -> Vec<u8> {
    let largo = CABECERA.saturating_add(cuerpo.len());
    let mut o = Vec::with_capacity(largo);
    o.extend_from_slice(&etiqueta.to_be_bytes());
    o.extend_from_slice(&(largo as u32).to_be_bytes());
    o.extend_from_slice(&codigo.to_be_bytes());
    o.extend_from_slice(cuerpo);
    o
}

fn palabras(valores: &[u32]) -> Vec<u8> {
    valores.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// El entero de 32 bits (mayor primero) en `en`.
fn be32(d: &[u8], en: usize) -> Result<u32, Fallo> {
    d.get(en..)
        .and_then(|r| r.first_chunk::<4>())
        .map(|b| u32::from_be_bytes(*b))
        .ok_or_else(|| Fallo::protocolo(format!("una respuesta del TPM de {} bytes, corta", d.len())))
}

struct Tpm {
    transporte: Transporte,
    interfaz: String,
    ruta: String,
    version: VersionTpm,
    fabricante: u32,
    firmware: u64,
    ausente: bool,
    diario: Diario,
}

impl Tpm {
    /// Manda una orden y devuelve el código y la respuesta entera, repitiéndola
    /// mientras el TPM lo pida.
    fn enviar(&mut self, orden: &[u8], duracion_ms: u64) -> Result<(u32, Vec<u8>), Fallo> {
        let autoprueba = be32(orden, 6)? == CC_AUTOPRUEBA;
        let mut pausa = PRIMERA_PAUSA_MS;
        let mut veces = 0;
        loop {
            let r = match self.transporte.transmitir(orden, duracion_ms) {
                Ok(r) => r,
                Err(f) => {
                    self.ausente = !self.transporte.responde();
                    return Err(f);
                }
            };
            let rc = be32(&r, 6)?;
            let repetir = match self.version {
                VersionTpm::V20 => rc == RC_REPETIR || (rc == RC_PROBANDO && !autoprueba),
                VersionTpm::V12 => rc == AVISO_REPETIR || rc == AVISO_PROBANDO,
            };
            if !repetir || veces >= REPETICIONES {
                return Ok((rc, r));
            }
            veces += 1;
            espera::pausa_ms(pausa);
            pausa = pausa.saturating_mul(2);
        }
    }

    /// Como `enviar`, pero el código tiene que ser el de éxito.
    fn exigir(&mut self, que: &str, orden: &[u8]) -> Result<Vec<u8>, Fallo> {
        match self.enviar(orden, CORTA)? {
            (0, r) => Ok(r),
            (rc, _) => Err(Fallo::nuevo(Causa::Rechazado, format!("{}: el TPM contestó {:#x}", que, rc))),
        }
    }

    /// Un TPM 1.2 contesta a una orden de 2.0 con su etiqueta, no con la de 2.0.
    fn detectar(&mut self) -> Result<VersionTpm, Fallo> {
        let orden = armar(SIN_SESIONES, CC_CAPACIDAD, &palabras(&[CAP_PROPIEDADES, PT_CUANTAS_ORDENES, 1]));
        let r = self.transporte.transmitir(&orden, CORTA)?;
        let v2 = r.first_chunk::<2>().is_some_and(|e| u16::from_be_bytes(*e) == SIN_SESIONES);
        Ok(if v2 { VersionTpm::V20 } else { VersionTpm::V12 })
    }

    fn propiedad(&mut self, cual: u32) -> Result<u32, Fallo> {
        let orden = armar(SIN_SESIONES, CC_CAPACIDAD, &palabras(&[CAP_PROPIEDADES, cual, 1]));
        let r = self.exigir("GetCapability", &orden)?;
        // Cabecera, «hay más», capacidad, cuántas, propiedad y valor.
        if be32(&r, 15)? == 0 || be32(&r, 19)? != cual {
            return Err(Fallo::protocolo(format!("el TPM no tiene la propiedad {:#x}", cual)));
        }
        be32(&r, 23)
    }

    fn capacidad_12(&mut self, area: u32, cual: &[u8]) -> Result<(u32, Vec<u8>), Fallo> {
        let mut cuerpo = palabras(&[area, cual.len() as u32]);
        cuerpo.extend_from_slice(cual);
        let (rc, r) = self.enviar(&armar(PIDE_1, ORD_CAPACIDAD, &cuerpo), CORTA)?;
        if rc != 0 {
            return Ok((rc, Vec::new()));
        }
        let largo = be32(&r, CABECERA)? as usize;
        let datos = r.get(14..).and_then(|d| d.get(..largo)).ok_or_else(|| Fallo::protocolo("GetCapability de TPM 1.2 corta"))?;
        Ok((0, datos.to_vec()))
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        match self.version {
            VersionTpm::V20 => self.arrancar_20(),
            VersionTpm::V12 => self.arrancar_12(),
        }
    }

    fn arrancar_20(&mut self) -> Result<(), Fallo> {
        let prueba = armar(SIN_SESIONES, CC_AUTOPRUEBA, &[0]);
        let (mut rc, _) = self.enviar(&prueba, AUTOPRUEBA)?;
        if rc == RC_SIN_ARRANCAR {
            self.diario.anotar("el firmware no arrancó el TPM: Startup(CLEAR)");
            self.exigir("Startup", &armar(SIN_SESIONES, CC_ARRANCAR, &SU_LIMPIO))?;
            rc = self.enviar(&prueba, AUTOPRUEBA)?.0;
        }
        if rc != 0 && rc != RC_PROBANDO {
            self.diario.avisar(format!("la autoprueba del TPM contestó {:#x}", rc));
        }
        self.fabricante = self.propiedad(PT_FABRICANTE)?;
        let alto = self.propiedad(PT_FIRMWARE_1)?;
        let bajo = self.propiedad(PT_FIRMWARE_2)?;
        self.firmware = (u64::from(alto) << 32) | u64::from(bajo);
        Ok(())
    }

    fn arrancar_12(&mut self) -> Result<(), Fallo> {
        let cual = PROP_FABRICANTE.to_be_bytes();
        let (mut rc, mut datos) = self.capacidad_12(CAP_PROPIEDAD, &cual)?;
        if rc == ERR_SIN_ARRANCAR {
            self.diario.anotar("el firmware no arrancó el TPM: Startup(ST_CLEAR)");
            self.exigir("Startup", &armar(PIDE_1, ORD_ARRANCAR, &ARRANQUE_LIMPIO))?;
            (rc, datos) = self.capacidad_12(CAP_PROPIEDAD, &cual)?;
        }
        if rc != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("GetCapability: el TPM contestó {:#x}", rc)));
        }
        self.fabricante = be32(&datos, 0)?;
        match self.enviar(&armar(PIDE_1, ORD_AUTOPRUEBA, &[]), AUTOPRUEBA)?.0 {
            0 => {}
            ERR_DESACTIVADO => self.diario.avisar("el TPM está desactivado en el firmware del equipo"),
            ERR_DESHABILITADO => self.diario.avisar("el TPM está deshabilitado en el firmware del equipo"),
            rc => self.diario.avisar(format!("la autoprueba del TPM contestó {:#x}", rc)),
        }
        // Etiqueta y versión: mayor, menor y las dos de la revisión.
        let (rc, version) = self.capacidad_12(CAP_VERSION, &[])?;
        match version.get(2..6) {
            Some(&[_, _, mayor, menor]) if rc == 0 => self.firmware = (u64::from(mayor) << 8) | u64::from(menor),
            _ => self.diario.anotar(format!("el TPM no dio su versión (código {:#x})", rc)),
        }
        Ok(())
    }

    /// Las cuatro letras del fabricante.
    fn letras(&self) -> String {
        self.fabricante.to_be_bytes().iter().filter(|b| b.is_ascii_graphic()).map(|b| char::from(*b)).collect()
    }

    /// Manda una orden corta y cuenta cómo fue.
    fn contar(&mut self, que: &str, orden: &[u8], notas: &mut Vec<String>) -> Option<u32> {
        match self.enviar(orden, CORTA) {
            Ok((rc, _)) => {
                notas.push(format!("{}: {:#x}", que, rc));
                Some(rc)
            }
            Err(f) => {
                notas.push(format!("{} falló: {}", que, f));
                None
            }
        }
    }
}

impl Comun for Tpm {
    fn describir(&self) -> String {
        let version = match self.version {
            VersionTpm::V12 => "1.2",
            VersionTpm::V20 => "2.0",
        };
        format!(
            "TPM {} por {}\nfabricante: {} ({:#010x})\nfirmware: {:#x}{}",
            version,
            self.interfaz,
            self.letras(),
            self.fabricante,
            self.firmware,
            if self.ausente { "\nno responde" } else { "" }
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        let (que, orden) = match self.version {
            VersionTpm::V20 => ("Shutdown(STATE)", armar(SIN_SESIONES, CC_APAGAR, &SU_ESTADO)),
            VersionTpm::V12 => ("SaveState", armar(PIDE_1, ORD_GUARDAR, &[])),
        };
        self.contar(que, &orden, &mut notas);
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = Vec::new();
        let mut retomado = false;
        match self.version {
            VersionTpm::V20 => {
                let prueba = armar(SIN_SESIONES, CC_AUTOPRUEBA, &[0]);
                if self.contar("SelfTest", &prueba, &mut notas) == Some(RC_SIN_ARRANCAR) {
                    retomado = true;
                    let estado = armar(SIN_SESIONES, CC_ARRANCAR, &SU_ESTADO);
                    if self.contar("Startup(STATE)", &estado, &mut notas) != Some(0) {
                        self.exigir("Startup(CLEAR)", &armar(SIN_SESIONES, CC_ARRANCAR, &SU_LIMPIO))?;
                        notas.push(String::from("Startup(CLEAR): se perdió lo que había en los PCR y en las sesiones"));
                    }
                    self.contar("SelfTest", &prueba, &mut notas);
                }
            }
            VersionTpm::V12 => {
                let prueba = armar(PIDE_1, ORD_AUTOPRUEBA, &[]);
                if self.contar("ContinueSelfTest", &prueba, &mut notas) == Some(ERR_SIN_ARRANCAR) {
                    retomado = true;
                    self.exigir("Startup", &armar(PIDE_1, ORD_ARRANCAR, &ARRANQUE_LIMPIO))?;
                    notas.push(String::from("Startup(ST_CLEAR): se perdió lo que había en los PCR"));
                    self.contar("ContinueSelfTest", &prueba, &mut notas);
                }
            }
        }
        if !self.transporte.responde() {
            return Err(Fallo::ausente("el TPM al despertar"));
        }
        Ok(Reanudacion { retomado, perdidas: 0, notas })
    }
}

impl ControladorPlataforma for Tpm {
    fn partes(&self) -> Vec<Parte> {
        vec![Parte { id: 0, clase: Clase::Tpm, nombre: String::from("TPM"), ruta: self.ruta.clone() }]
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        if parte != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        }
        Ok(Lectura::Tpm(InfoTpm {
            version: self.version,
            interfaz: self.interfaz.clone(),
            fabricante: self.fabricante,
            firmware: self.firmware,
        }))
    }

    fn ordenar(&mut self, parte: IdParte, orden: Orden) -> Result<Respuesta, Fallo> {
        let Orden::Tpm(orden) = orden else {
            return Err(Fallo::no_soportado("esa orden en un TPM"));
        };
        if parte != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "esa parte no existe"));
        }
        if !(CABECERA..=MAXIMO).contains(&orden.len()) || be32(&orden, 2)? as usize != orden.len() {
            return Err(Fallo::nuevo(Causa::Argumento, "la orden del TPM no mide lo que dice su cabecera"));
        }
        let (_, respuesta) = self.enviar(&orden, DE_CLIENTE)?;
        Ok(Respuesta::Bytes(respuesta))
    }
}

/// El TPM que describe el ACPI: la tabla `TPM2` dice cómo se le habla; sin ella
/// es uno de la interfaz FIFO en memoria.
fn concedido(c: AcpiConcedido) -> Result<(Transporte, String, String, Option<VersionTpm>), Fallo> {
    let AcpiConcedido { aparato, tablas, concesion } = c;
    let ruta = aparato.ruta();
    let tpm2 = match tablas.iter().find(|(firma, _)| firma == "TPM2") {
        Some((_, t)) => {
            let campos = t.get(40..52).ok_or_else(|| Fallo::protocolo(format!("una tabla TPM2 de {} bytes", t.len())))?;
            let (control, metodo) = campos.split_at(8);
            let control = control.iter().rev().fold(0u64, |v, b| (v << 8) | u64::from(*b));
            let metodo = metodo.iter().rev().fold(0u32, |v, b| (v << 8) | u32::from(*b));
            Some((control, metodo))
        }
        None => None,
    };
    let version = tpm2.map(|_| VersionTpm::V20);
    match tpm2 {
        None | Some((_, TIS_POR_MEMORIA)) => {
            let registros = crb::mapear(&*concesion, BASE_TIS, 0x1000)?;
            let tis = Transporte::Tis(Tis(Box::new(PorMemoria(registros))));
            if !tis.responde() {
                return Err(Fallo::ausente("no hay un TPM en 0xfed40000"));
            }
            Ok((tis, String::from("TIS por memoria"), ruta, version))
        }
        Some((control, metodo @ (crb::POR_ACPI | crb::BUFER | crb::BUFER_Y_ACPI))) => {
            let crb = Crb::nuevo(aparato, &*concesion, control, metodo)?;
            let nombre = if metodo == crb::BUFER { "CRB" } else { "CRB con arranque por el ACPI" };
            Ok((Transporte::Crb(crb), String::from(nombre), ruta, version))
        }
        Some((_, metodo)) => Err(Fallo::no_soportado(&format!(
            "el método de arranque {} de la tabla TPM2 (SMC de ARM, Pluton o FF-A)",
            metodo
        ))),
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, diario, .. } = contexto;
    let (transporte, interfaz, ruta, version) = match aparato {
        AparatoModulo::Spi(spi) => {
            let ruta = spi.acpi().map_or_else(String::new, |a| a.ruta());
            (Transporte::Tis(Tis(Box::new(PorSpi(spi)))), String::from("TIS por SPI"), ruta, None)
        }
        AparatoModulo::I2c(i2c) => {
            let ruta = i2c.acpi().map_or_else(String::new, |a| a.ruta());
            (Transporte::Tis(Tis(Box::new(PorI2c::nuevo(i2c)?))), String::from("TIS por I²C"), ruta, None)
        }
        AparatoModulo::Otro { bus, conexion } if bus == "acpi-concedido" => {
            let c = conexion
                .downcast::<AcpiConcedido>()
                .map_err(|_| Fallo::nuevo(Causa::Argumento, "«acpi-concedido» sin el aparato concedido"))?;
            concedido(*c)?
        }
        _ => return Err(Fallo::nuevo(Causa::Argumento, "el TPM llega por el ACPI, por SPI o por I²C")),
    };
    let mut tpm = Tpm {
        transporte,
        interfaz,
        ruta,
        version: version.unwrap_or(VersionTpm::V20),
        fabricante: 0,
        firmware: 0,
        ausente: false,
        diario,
    };
    if version.is_none() {
        tpm.version = tpm.detectar().map_err(|f| f.en("al preguntar al TPM su versión"))?;
    }
    tpm.arrancar()?;
    Ok(Box::new(tpm))
}
