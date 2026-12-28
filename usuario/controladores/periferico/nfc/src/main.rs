//! Lectores NFC: PN533 y SCL3711, el PaSoRi con PN533, el ACR122U, el Sony
//! RC-S380, los NXP NCI (PN547, PN7150…) por I²C y el PN532 de placa por I²C o
//! SPI.
//!
//! Declaración: `docs/declaraciones/ctl-periferico-nfc.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod bus53x;
mod nci;
mod pn533;
mod port100;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::periferico::{CambioPeriferico, ControladorPeriferico, Funcion, LectorNfc, Periferico};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Contexto, Fallo, Regla};
use nfc::pn53x::{Chip, Pn53x};

const PN533: u64 = 1;
const PASORI: u64 = 2;
const ACR122: u64 = 3;
const PORT100: u64 = 4;
const NXP: u64 = 5;
const PN532: u64 = 6;

/// El aviso de que el aparato USB se fue.
const RETIRO: u32 = 0;

const LECTORES: [Regla; 12] = [
    Regla::usb(0x04cc, 0x2533).dato(PN533),
    Regla::usb(0x04e6, 0x5591).dato(PN533),
    Regla::usb(0x054c, 0x02e1).dato(PASORI),
    Regla::usb(0x072f, 0x2200).dato(ACR122),
    Regla::usb(0x054c, 0x06c1).dato(PORT100),
    Regla::usb(0x054c, 0x06c3).dato(PORT100),
    Regla::acpi("NXP1001").dato(NXP),
    Regla::acpi("NXP1002").dato(NXP),
    Regla::acpi("NXP7471").dato(NXP),
    // Los `compatible` de un `PRP0001`: de qué bus cuelga lo dice el aparato.
    Regla::acpi("nxp,pn532").dato(PN532),
    Regla::acpi("nxp,pn532-i2c").dato(PN532),
    Regla::acpi("nxp,pn533-i2c").dato(PN532),
];

controlador::modulo! {
    nombre: "ctl-periferico-nfc",
    familia: Periferico,
    reglas: &LECTORES,
    firmware: &[],
    iniciar: iniciar,
}

/// Lo que cada lector hace además de leer etiquetas.
pub trait Lector: LectorNfc {
    fn suspender(&self) -> Vec<String>;
    fn reanudar(&self) -> Result<(), Fallo>;
    fn retirar(&self);
    fn ausente(&self) -> bool;
}

struct Controlador {
    nombre: String,
    lector: Arc<dyn Lector>,
    diario: Diario,
}

impl Comun for Controlador {
    fn describir(&self) -> String {
        format!("{}: lector NFC {}", self.nombre, self.lector.info().chip)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.lector.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.lector.suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.lector.reanudar()?;
        Ok(Reanudacion::default())
    }
}

impl ControladorPeriferico for Controlador {
    fn funciones(&mut self) -> Vec<(String, Funcion)> {
        alloc::vec![(String::from("0"), Funcion::Nfc(Arc::clone(&self.lector) as Arc<dyn LectorNfc>))]
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioPeriferico> {
        if numero == RETIRO {
            self.lector.retirar();
        }
        Vec::new()
    }
}

impl Drop for Controlador {
    fn drop(&mut self) {
        self.lector.retirar();
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    let Contexto { nombre, aparato, avisos, dato, mut diario, .. } = contexto;
    let lector: Arc<dyn Lector> = match dato {
        NXP => Arc::new(nci::Nci::nuevo(aparato.i2c()?, &mut diario)?),
        PN532 => match aparato {
            AparatoModulo::Spi(a) => {
                let cable = bus53x::Bus53x::nuevo(bus53x::PorSpi::nuevo(a)?)?;
                Arc::new(pn533::Pn533::nuevo(Pn53x::nuevo(cable, Chip::Pn532)?))
            }
            otro => {
                let cable = bus53x::Bus53x::nuevo(bus53x::PorI2c(otro.i2c()?))?;
                Arc::new(pn533::Pn533::nuevo(Pn53x::nuevo(cable, Chip::Pn532)?))
            }
        },
        PORT100 => {
            let usb = pn533::Puntos::abrir(aparato.usb()?, &avisos, RETIRO)?;
            Arc::new(port100::Port100::nuevo(usb, &mut diario)?)
        }
        ACR122 => {
            let usb = pn533::Puntos::abrir(aparato.usb()?, &avisos, RETIRO)?;
            Arc::new(pn533::Pn533::nuevo(Pn53x::nuevo(pn533::Acr122::nuevo(usb)?, Chip::Acr122)?))
        }
        _ => {
            let usb = pn533::Puntos::abrir(aparato.usb()?, &avisos, RETIRO)?;
            let chip = if dato == PASORI { Chip::PaSoRi } else { Chip::Pn533 };
            Arc::new(pn533::Pn533::nuevo(Pn53x::nuevo(pn533::Directo::nuevo(usb), chip)?))
        }
    };
    diario.anotar(format!("{}: {}", nombre, lector.info().chip));
    Ok(Box::new(Controlador { nombre, lector, diario }))
}
