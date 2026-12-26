//! SMBus de nForce 2 a MCP79: el modelo de registros SMBus del ACPI (el del
//! controlador embebido), dos controladores en los BAR 4 y 5.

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
use controlador::{Causa, Contexto, Fallo, Regla, espera};

controlador::modulo! {
    nombre: "ctl-buses-smbus-nvidia",
    familia: Buses,
    reglas: &[
        Regla::pci(0x10de, 0x0064), Regla::pci(0x10de, 0x0084), Regla::pci(0x10de, 0x00d4),
        Regla::pci(0x10de, 0x00e4), Regla::pci(0x10de, 0x0052), Regla::pci(0x10de, 0x0034),
        Regla::pci(0x10de, 0x0264), Regla::pci(0x10de, 0x0368), Regla::pci(0x10de, 0x03eb),
        Regla::pci(0x10de, 0x0446), Regla::pci(0x10de, 0x0542), Regla::pci(0x10de, 0x07d8),
        Regla::pci(0x10de, 0x0752), Regla::pci(0x10de, 0x0aa2),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const PROTOCOLO: u16 = 0x00;
const ESTADO: u16 = 0x01;
const DIRECCION: u16 = 0x02;
const COMANDO: u16 = 0x03;
const DATOS: u16 = 0x04;
const CUENTA: u16 = 0x24;
const ESTADO_ABORTO: u16 = 0x3c;
const CONTROL: u16 = 0x3e;

const LEER: u8 = 1;
const RAPIDA: u8 = 0x02;
const BYTE: u8 = 0x04;
const BYTE_CON_DATO: u8 = 0x06;
const PALABRA: u8 = 0x08;
const BLOQUE_SMBUS: u8 = 0x0a;
const HECHO: u8 = 0x80;
const CODIGO: u8 = 0x1f;
const ABORTAR: u8 = 0x20;
const CON_PEC: u8 = 0x80;

struct Nforce {
    puertos: Box<dyn PuertosEs>,
}

impl Nforce {
    fn leer(&self, r: u16) -> Result<u8, Fallo> {
        self.puertos.leer8(r)
    }

    fn escribir(&self, r: u16, v: u8) -> Result<(), Fallo> {
        self.puertos.escribir8(r, v)
    }

    fn abortar(&self) -> Result<(), Fallo> {
        self.escribir(CONTROL, ABORTAR)?;
        let hecho = espera::hasta(100_000, || self.leer(ESTADO_ABORTO).is_ok_and(|v| v & 1 != 0));
        self.escribir(ESTADO_ABORTO, 1)?;
        if hecho { Ok(()) } else { Err(Fallo::plazo("abortar la transacción SMBus")) }
    }

    fn transaccion(&self, protocolo: u8, plazo: &Plazo) -> Result<(), Fallo> {
        self.escribir(PROTOCOLO, protocolo)?;
        loop {
            espera::pausa_us(100);
            let e = self.leer(ESTADO)?;
            if e != 0 {
                return match (e & HECHO != 0, e & CODIGO) {
                    (true, 0) => Ok(()),
                    // Códigos del SMBus del ACPI: 0x10 no contestó.
                    (_, 0x10) => Err(Fallo::nuevo(Causa::Rechazado, format!("nadie contestó (estado {:#04x})", e))),
                    _ => Err(Fallo::protocolo(format!("la transacción falló (estado {:#04x})", e))),
                };
            }
            if plazo.vencido() {
                self.abortar()?;
                return Err(Fallo::plazo(&format!("el SMBus (estado {:#04x})", e)));
            }
        }
    }
}

impl Anfitrion for Nforce {
    fn ejecutar(&mut self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo_ms: u32) -> Result<(), Fallo> {
        self.hacer(direccion, operacion, 0, leido, plazo_ms)
    }

    /// El controlador pone el PEC solo en palabras y bloques.
    fn ejecutar_con_pec(&mut self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo_ms: u32) -> Result<(), Fallo> {
        match operacion {
            Operacion::EscribirPalabra(..) | Operacion::LeerPalabra(_) | Operacion::EscribirBloque(..) | Operacion::LeerBloque(_) => {
                self.hacer(direccion, operacion, CON_PEC, leido, plazo_ms)
            }
            _ => Err(Fallo::no_soportado("PEC fuera de palabras y bloques en nForce")),
        }
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        self.abortar()
    }
}

impl Nforce {
    fn hacer(&self, direccion: u8, operacion: &Operacion, pec: u8, leido: &mut Vec<u8>, plazo_ms: u32) -> Result<(), Fallo> {
        let plazo = Plazo::ms(plazo_ms);
        let leer = if operacion.modifica() { 0 } else { LEER };
        self.escribir(DIRECCION, direccion << 1)?;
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
                let [bajo, alto] = v.to_le_bytes();
                self.escribir(DATOS, bajo)?;
                self.escribir(DATOS + 1, alto)?;
                PALABRA
            }
            Operacion::LeerPalabra(c) => {
                self.escribir(COMANDO, *c)?;
                PALABRA
            }
            Operacion::EscribirBloque(c, d) => {
                self.escribir(COMANDO, *c)?;
                self.escribir(CUENTA, d.len() as u8)?;
                for (n, b) in d.iter().take(BLOQUE).enumerate() {
                    self.escribir(DATOS + n as u16, *b)?;
                }
                BLOQUE_SMBUS
            }
            Operacion::LeerBloque(c) => {
                self.escribir(COMANDO, *c)?;
                BLOQUE_SMBUS
            }
            Operacion::EscribirI2c(..) | Operacion::LeerI2c(..) => return Err(Fallo::no_soportado("bloque I²C en nForce")),
        };
        self.transaccion(protocolo | leer | pec, &plazo)?;
        let cuantos = match operacion {
            Operacion::RecibirByte | Operacion::LeerByte(_) => 1,
            Operacion::LeerPalabra(_) => 2,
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
            leido.push(self.leer(DATOS + n as u16)?);
        }
        Ok(())
    }
}

struct Modulo {
    buses: Vec<Arc<BusSmbus<Nforce>>>,
    _aparato: Aparato,
}

impl Chip for Modulo {
    fn describir(&self) -> String {
        format!("SMBus nForce: {} controladores", self.buses.len())
    }

    fn suspender(&mut self) -> Vec<String> {
        for bus in &self.buses {
            let _en_curso = bus.anfitrion.tomar();
        }
        alloc::vec![String::from("SMBus sin transacciones en curso")]
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        controlador::pci::Capacidades::de(&self._aparato).despertar()?;
        Ok(alloc::vec![String::from("SMBus en D0")])
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, .. } = contexto;
    let aparato = aparato.pci()?;
    let estado = Arc::new(Estado::default());
    let mut buses = Vec::new();
    let mut ofrecidos = Vec::new();
    for (lugar, barra) in [("0", 4), ("1", 5)] {
        // Los nForce 2 más viejos dan la base en la configuración y no en un
        // BAR: ahí el núcleo no concede los puertos.
        match comun_buses::puertos::de_bar(&aparato, barra, 0x40) {
            Ok(puertos) => {
                let bus = Arc::new(BusSmbus::nuevo(format!("{}-{}", nombre, lugar), Proteccion::Memorias, Nforce { puertos }, estado.clone()));
                ofrecidos.push((String::from(lugar), Cosa::I2c(bus.clone())));
                buses.push(bus);
            }
            Err(f) => estado.avisar(&nombre, format!("sin el controlador {}: {}", lugar, f)),
        }
    }
    if buses.is_empty() {
        return Err(Fallo::nuevo(Causa::NoSoportado, "ningún controlador SMBus del nForce está en un BAR"));
    }
    Ok(Box::new(ModuloFijo::nuevo(Modulo { buses, _aparato: aparato }, ofrecidos, estado)))
}
