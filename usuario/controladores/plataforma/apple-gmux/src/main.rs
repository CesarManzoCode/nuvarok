//! El gmux de los MacBook Pro con dos gráficas (`APP000B`): brillo de la
//! pantalla, cuál de las dos gráficas la maneja y la corriente de la dedicada.
//! Se habla por puertos, directos o por índice según el modelo. Los que lo
//! tienen en memoria no se manejan. Fuentes: I-116.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::buses::acpi::{AparatoAcpi, PuertosEs};
use controlador::familias::plataforma::{Brillo, Clase, ControladorPlataforma, Lectura, Orden, Plataforma, Respuesta};
use controlador::{Contexto, Fallo, Regla, espera};
use marcas::{Equipo, Partes, fuera, no_admite};

controlador::modulo! {
    nombre: "ctl-plataforma-apple-gmux",
    familia: Plataforma,
    reglas: &[Regla::acpi("APP000B")],
    firmware: &[],
    iniciar: iniciar,
}

const VERSION: u16 = 0x04;
const PANTALLA: u16 = 0x10;
const CANAL_DDC: u16 = 0x28;
const EXTERNA: u16 = 0x40;
const CORRIENTE: u16 = 0x50;
const BRILLO_MAXIMO: u16 = 0x70;
const BRILLO: u16 = 0x74;
const MASCARA_BRILLO: u32 = 0x00ff_ffff;
// Por índice.
const VALOR: u16 = 0xc2;
const PEDIR: u16 = 0xd0;
const MANDAR: u16 = 0xd4;
const VUELTAS: u32 = 200;
const PAUSA_US: u64 = 100;
const PLAZO_NS: i64 = 100_000_000;

#[derive(Clone, Copy)]
enum Clave {
    Brillo,
    Integrada,
    Apagada,
}

struct Gmux {
    acpi: Box<dyn AparatoAcpi>,
    puertos: Box<dyn PuertosEs>,
    por_indice: bool,
    maximo: u32,
    partes: Partes<Clave>,
    /// Como se la dejó: el aparato no lo dice.
    apagada: bool,
}

impl Gmux {
    /// Espera a que el bit 0 del puerto de mandar sea `puesto`.
    fn esperar(&self, puesto: bool) -> Result<(), Fallo> {
        let plazo = monotonico().saturating_add(PLAZO_NS);
        for _ in 0..VUELTAS {
            if (self.puertos.leer8(MANDAR)? & 1 != 0) == puesto {
                if puesto {
                    self.puertos.leer8(PEDIR)?;
                }
                return Ok(());
            }
            if !puesto {
                self.puertos.leer8(PEDIR)?;
            }
            if monotonico() >= plazo {
                break;
            }
            espera::pausa_us(PAUSA_US);
        }
        Err(Fallo::plazo("el gmux"))
    }

    fn preparar(&self, registro: u16) -> Result<(), Fallo> {
        self.esperar(false)?;
        self.puertos.escribir8(PEDIR, registro as u8)?;
        self.esperar(true)
    }

    fn confirmar(&self, registro: u16) -> Result<(), Fallo> {
        self.esperar(false)?;
        self.puertos.escribir8(MANDAR, registro as u8)?;
        self.esperar(true)
    }

    fn leer8(&self, registro: u16) -> Result<u8, Fallo> {
        if !self.por_indice {
            return self.puertos.leer8(registro);
        }
        self.preparar(registro)?;
        self.puertos.leer8(VALOR)
    }

    fn leer32(&self, registro: u16) -> Result<u32, Fallo> {
        if !self.por_indice {
            return self.puertos.leer32(registro);
        }
        self.preparar(registro)?;
        self.puertos.leer32(VALOR)
    }

    fn escribir8(&self, registro: u16, valor: u8) -> Result<(), Fallo> {
        if !self.por_indice {
            return self.puertos.escribir8(registro, valor);
        }
        self.puertos.escribir8(VALOR, valor)?;
        self.confirmar(registro)
    }

    fn escribir32(&self, registro: u16, valor: u32) -> Result<(), Fallo> {
        if !self.por_indice {
            return self.puertos.escribir32(registro, valor);
        }
        for (i, b) in (0..4u16).zip(valor.to_le_bytes()) {
            self.puertos.escribir8(VALOR + i, b)?;
        }
        self.confirmar(registro)
    }

    fn integrada(&self) -> Result<bool, Fallo> {
        Ok(self.leer8(PANTALLA)? & 1 == 0)
    }
}

impl Equipo for Gmux {
    type Clave = Clave;

    fn partes(&self) -> &Partes<Clave> {
        &self.partes
    }

    fn describir(&self) -> String {
        format!("gmux {} en {}\n", if self.por_indice { "por índice" } else { "directo" }, self.acpi.ruta())
    }

    fn leer(&mut self, clave: Clave) -> Result<Lectura, Fallo> {
        Ok(match clave {
            Clave::Brillo => {
                let v = u64::from(self.leer32(BRILLO)? & MASCARA_BRILLO);
                let actual = (v * 100 + u64::from(self.maximo) / 2) / u64::from(self.maximo.max(1));
                let niveles: Vec<u32> = (0..=100).collect();
                Lectura::Brillo(Brillo { actual: actual.min(100) as u32, niveles, ..Brillo::default() })
            }
            Clave::Integrada => Lectura::Interruptor(self.integrada()?),
            Clave::Apagada => Lectura::Interruptor(self.apagada),
        })
    }

    fn ordenar(&mut self, clave: Clave, orden: &Orden) -> Result<Respuesta, Fallo> {
        match (clave, orden) {
            (Clave::Brillo, Orden::Brillo(p)) => {
                if *p > 100 {
                    return Err(fuera("el brillo va de 0 a 100"));
                }
                let v = u64::from(*p) * u64::from(self.maximo) / 100;
                self.escribir32(BRILLO, v as u32)?;
            }
            (Clave::Integrada, Orden::Interruptor(si)) => {
                if !*si && self.apagada {
                    return Err(Fallo::no_soportado("la gráfica dedicada está apagada: primero hay que encenderla"));
                }
                // El canal de identificación primero; la salida externa va con él.
                self.escribir8(CANAL_DDC, if *si { 1 } else { 2 })?;
                self.escribir8(PANTALLA, if *si { 2 } else { 3 })?;
                self.escribir8(EXTERNA, if *si { 2 } else { 3 })?;
            }
            (Clave::Apagada, Orden::Interruptor(si)) => {
                if *si && !self.integrada()? {
                    return Err(Fallo::no_soportado("la pantalla la maneja la gráfica dedicada"));
                }
                self.escribir8(CORRIENTE, 1)?;
                self.escribir8(CORRIENTE, if *si { 0 } else { 3 })?;
                self.apagada = *si;
            }
            _ => return Err(no_admite()),
        }
        Ok(Respuesta::Hecho)
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, diario, .. } = contexto;
    let acpi = aparato.acpi()?;
    let puertos = acpi.puertos(0).map_err(|f| f.en("sus puertos (el gmux en memoria no se maneja)"))?;
    let mut por_indice = false;
    // Sin versión en los puertos directos, es el de por índice, que contesta
    // a una firma.
    if (puertos.leer8(VERSION)?, puertos.leer8(VERSION + 1)?, puertos.leer8(VERSION + 2)?) == (0xff, 0xff, 0xff) {
        puertos.escribir8(0xcc, 0xaa)?;
        puertos.escribir8(0xcd, 0x55)?;
        puertos.escribir8(0xce, 0)?;
        if (puertos.leer8(0xcc)?, puertos.leer8(0xcd)?) != (0xaa, 0x55) {
            return Err(Fallo::no_soportado("no contesta ningún gmux conocido"));
        }
        por_indice = true;
    }
    let mut g = Gmux { acpi, puertos, por_indice, maximo: 0, partes: Partes::default(), apagada: false };
    g.maximo = g.leer32(BRILLO_MAXIMO)? & MASCARA_BRILLO;
    if g.maximo != 0 {
        g.partes.agregar(Clase::BrilloPantalla, "brillo de la pantalla", Clave::Brillo);
    }
    g.partes.agregar(Clase::Interruptor, "gráfica integrada", Clave::Integrada);
    g.partes.agregar(Clase::Interruptor, "gráfica dedicada apagada", Clave::Apagada);
    marcas::controlador(g, diario)
}
