//! SMBus 2.0 del AMD 8111: los registros SMBus del ACPI, pero detrás del
//! protocolo de un controlador embebido (puerto de datos y puerto de orden).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Aparato;
use comun_buses::Estado;
use comun_buses::espera::Plazo;
use comun_buses::fijo::{Chip, Cosa, ModuloFijo};
use comun_buses::smbus::{Anfitrion, BLOQUE, BusSmbus, Operacion, Proteccion};
use controlador::buses::acpi::PuertosEs;
use controlador::familias::buses::{Buses, ControladorBuses};
use controlador::pci::Capacidades;
use controlador::{Causa, Contexto, Fallo, Regla, espera};

controlador::modulo! {
    nombre: "ctl-buses-smbus-amd8111",
    familia: Buses,
    reglas: &[Regla::pci(0x1022, 0x746a)],
    firmware: &[],
    iniciar: iniciar,
}

const EC_DATO: u16 = 0x00;
const EC_ORDEN: u16 = 0x04;
const EC_LLENO_SALIDA: u8 = 0x01;
const EC_LLENO_ENTRADA: u8 = 0x02;
const EC_LEER: u8 = 0x80;
const EC_ESCRIBIR: u8 = 0x81;

const PROTOCOLO: u8 = 0x00;
const ESTADO: u8 = 0x01;
const DIRECCION: u8 = 0x02;
const COMANDO: u8 = 0x03;
const DATOS: u8 = 0x04;
const CUENTA: u8 = 0x24;

const LEER: u8 = 1;
const RAPIDA: u8 = 0x02;
const BYTE: u8 = 0x04;
const BYTE_CON_DATO: u8 = 0x06;
const PALABRA: u8 = 0x08;
const BLOQUE_SMBUS: u8 = 0x0a;
const BLOQUE_I2C: u8 = 0x4a;
const CON_PEC: u8 = 0x80;
const HECHO: u8 = 0x80;
const CODIGO: u8 = 0x1f;

struct Amd8111 {
    puertos: Box<dyn PuertosEs>,
}

impl Amd8111 {
    fn ec_esperar(&self, bit: u8, puesto: bool) -> Result<(), Fallo> {
        if !espera::hasta(10_000, || self.puertos.leer8(EC_ORDEN).is_ok_and(|v| (v & bit != 0) == puesto)) {
            return Err(Fallo::plazo("el controlador embebido del SMBus"));
        }
        Ok(())
    }

    fn mandar(&self, puerto: u16, valor: u8) -> Result<(), Fallo> {
        self.ec_esperar(EC_LLENO_ENTRADA, false)?;
        self.puertos.escribir8(puerto, valor)
    }

    fn leer(&self, registro: u8) -> Result<u8, Fallo> {
        self.mandar(EC_ORDEN, EC_LEER)?;
        self.mandar(EC_DATO, registro)?;
        self.ec_esperar(EC_LLENO_SALIDA, true)?;
        self.puertos.leer8(EC_DATO)
    }

    fn escribir(&self, registro: u8, valor: u8) -> Result<(), Fallo> {
        self.mandar(EC_ORDEN, EC_ESCRIBIR)?;
        self.mandar(EC_DATO, registro)?;
        self.mandar(EC_DATO, valor)
    }

    fn datos(&self, d: &[u8]) -> Result<(), Fallo> {
        for (n, b) in d.iter().take(BLOQUE).enumerate() {
            self.escribir(DATOS + n as u8, *b)?;
        }
        Ok(())
    }

    fn hacer(&self, direccion: u8, operacion: &Operacion, pec: u8, leido: &mut Vec<u8>, plazo: &Plazo) -> Result<(), Fallo> {
        let protocolo = match operacion {
            Operacion::Rapida => RAPIDA,
            Operacion::EnviarByte(b) => {
                self.escribir(COMANDO, *b)?;
                BYTE
            }
            Operacion::RecibirByte => BYTE,
            Operacion::EscribirByte(c, v) => {
                self.escribir(COMANDO, *c)?;
                self.escribir(DATOS, *v)?;
                BYTE_CON_DATO
            }
            Operacion::LeerByte(c) => {
                self.escribir(COMANDO, *c)?;
                BYTE_CON_DATO
            }
            Operacion::EscribirPalabra(c, v) => {
                self.escribir(COMANDO, *c)?;
                self.datos(&v.to_le_bytes())?;
                PALABRA
            }
            Operacion::LeerPalabra(c) => {
                self.escribir(COMANDO, *c)?;
                PALABRA
            }
            Operacion::EscribirBloque(c, d) => {
                self.escribir(COMANDO, *c)?;
                self.escribir(CUENTA, d.len() as u8)?;
                self.datos(d)?;
                BLOQUE_SMBUS
            }
            Operacion::LeerBloque(c) => {
                self.escribir(COMANDO, *c)?;
                BLOQUE_SMBUS
            }
            Operacion::EscribirI2c(c, d) => {
                self.escribir(COMANDO, *c)?;
                self.escribir(CUENTA, d.len() as u8)?;
                self.datos(d)?;
                BLOQUE_I2C
            }
            Operacion::LeerI2c(c, n) => {
                self.escribir(COMANDO, *c)?;
                self.escribir(CUENTA, *n as u8)?;
                BLOQUE_I2C
            }
        };
        let leer = if operacion.modifica() { 0 } else { LEER };
        self.escribir(DIRECCION, direccion << 1)?;
        self.escribir(PROTOCOLO, protocolo | leer | pec)?;
        let e = loop {
            let e = self.leer(ESTADO)?;
            if e & HECHO != 0 {
                break e;
            }
            if plazo.vencido() {
                return Err(Fallo::plazo(&format!("el SMBus (estado {:#04x})", e)));
            }
            espera::pausa_us(100);
        };
        match e & CODIGO {
            0 => {}
            0x10 => return Err(Fallo::nuevo(Causa::Rechazado, format!("nadie contestó (estado {:#04x})", e))),
            _ => return Err(Fallo::protocolo(format!("la transacción falló (estado {:#04x})", e))),
        }
        let cuantos = match operacion {
            Operacion::RecibirByte | Operacion::LeerByte(_) => 1,
            Operacion::LeerPalabra(_) => 2,
            Operacion::LeerI2c(_, n) => (*n).min(BLOQUE),
            Operacion::LeerBloque(_) => {
                let n = usize::from(self.leer(CUENTA)?);
                if n == 0 || n > BLOQUE {
                    return Err(Fallo::protocolo(format!("el aparato anuncia un bloque de {} bytes", n)));
                }
                n
            }
            _ => 0,
        };
        for n in 0..cuantos {
            leido.push(self.leer(DATOS + n as u8)?);
        }
        Ok(())
    }
}

impl Anfitrion for Amd8111 {
    fn ejecutar(&mut self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo_ms: u32) -> Result<(), Fallo> {
        self.hacer(direccion, operacion, 0, leido, &Plazo::ms(plazo_ms))
    }

    /// El controlador pone el PEC solo en palabras y bloques.
    fn ejecutar_con_pec(&mut self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo_ms: u32) -> Result<(), Fallo> {
        match operacion {
            Operacion::EscribirPalabra(..) | Operacion::LeerPalabra(_) | Operacion::EscribirBloque(..) | Operacion::LeerBloque(_) => {
                self.hacer(direccion, operacion, CON_PEC, leido, &Plazo::ms(plazo_ms))
            }
            _ => Err(Fallo::no_soportado("PEC fuera de palabras y bloques en el AMD 8111")),
        }
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("abortar una transacción en el AMD 8111"))
    }

    fn hace_i2c(&self) -> bool {
        true
    }
}

struct Modulo {
    bus: Arc<BusSmbus<Amd8111>>,
    aparato: Aparato,
}

impl Chip for Modulo {
    fn describir(&self) -> String {
        String::from("SMBus 2.0 del AMD 8111")
    }

    fn suspender(&mut self) -> Vec<String> {
        let _en_curso = self.bus.anfitrion.tomar();
        alloc::vec![String::from("SMBus sin transacciones en curso")]
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        Ok(alloc::vec![String::from("SMBus en D0")])
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, .. } = contexto;
    let aparato = aparato.pci()?;
    Capacidades::de(&aparato).despertar()?;
    let puertos = comun_buses::puertos::de_bar(&aparato, 0, 8)?;
    let estado = Arc::new(Estado::default());
    // En los chipsets de AMD solo se lee, como en el FCH.
    let bus = Arc::new(BusSmbus::nuevo(nombre, Proteccion::SoloLectura, Amd8111 { puertos }, estado.clone()));
    let buses = alloc::vec![(String::from("0"), Cosa::I2c(bus.clone()))];
    Ok(Box::new(ModuloFijo::nuevo(Modulo { bus, aparato }, buses, estado)))
}
