//! SMBus 1.0 de los AMD 756, 766, 768 y 8111 (función del ACPI) y del primer
//! nForce. Los de AMD dan la base en la configuración PCI; el nForce, en el
//! BAR 1.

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
use controlador::buses::concesion::{Concesion, PciConcedido};
use controlador::familias::buses::{Buses, ControladorBuses};
use controlador::modulo::AparatoModulo;
use controlador::pci::Capacidades;
use controlador::{Causa, Con, Contexto, Fallo, Regla, espera};

controlador::modulo! {
    nombre: "ctl-buses-smbus-amd756",
    familia: Buses,
    reglas: &[
        Regla::otro("pci-puertos", "1022:740b"), Regla::pci(0x1022, 0x740b),
        Regla::otro("pci-puertos", "1022:7413"), Regla::pci(0x1022, 0x7413),
        Regla::otro("pci-puertos", "1022:7443"), Regla::pci(0x1022, 0x7443),
        Regla::otro("pci-puertos", "1022:746b"), Regla::pci(0x1022, 0x746b),
        Regla::pci(0x10de, 0x01b4),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const ESTADO: u16 = 0x0;
const CONTROL: u16 = 0x2;
const DIRECCION: u16 = 0x4;
const DATO: u16 = 0x6;
const COMANDO: u16 = 0x8;
const BLOQUE_DATO: u16 = 0x9;

const ABORTADO: u16 = 1;
const CHOQUE: u16 = 1 << 1;
const ERROR_PROTOCOLO: u16 = 1 << 2;
const EN_CICLO: u16 = 1 << 3;
const HECHO: u16 = 1 << 4;
const SIN_PLAZO: u16 = 1 << 5;
const BUS_OCUPADO: u16 = 1 << 11;
const BANDERAS: u16 = ABORTADO | CHOQUE | ERROR_PROTOCOLO | HECHO | SIN_PLAZO;
const ARRANCAR: u16 = 1 << 3;
const ABORTAR: u16 = 1 << 5;
const RAPIDA: u16 = 0;
const BYTE: u16 = 1;
const BYTE_CON_DATO: u16 = 2;
const PALABRA: u16 = 3;
const BLOQUE_SMBUS: u16 = 5;

struct Amd756 {
    puertos: Box<dyn PuertosEs>,
}

impl Amd756 {
    fn abortar(&self) -> Result<(), Fallo> {
        let v = self.puertos.leer16(CONTROL)?;
        self.puertos.escribir16(CONTROL, v | ABORTAR)?;
        espera::pausa_ms(100);
        self.puertos.escribir16(ESTADO, BANDERAS)
    }

    /// Espera a que se apaguen los bits de `ocupado`; devuelve el estado.
    fn libre(&self, ocupado: u16, plazo: &Plazo) -> Result<u16, Fallo> {
        let mut e = 0;
        let ya = espera::hasta(plazo.restante_us(), || match self.puertos.leer16(ESTADO) {
            Ok(v) => {
                e = v;
                v & ocupado == 0
            }
            Err(_) => false,
        });
        if !ya {
            self.abortar()?;
            return Err(Fallo::plazo(&format!("el SMBus (estado {:#06x})", e)));
        }
        Ok(e)
    }

    fn transaccion(&self, ciclo: u16, plazo: &Plazo) -> Result<(), Fallo> {
        self.puertos.escribir16(CONTROL, ciclo)?;
        self.libre(EN_CICLO | BUS_OCUPADO, plazo)?;
        let v = self.puertos.leer16(CONTROL)?;
        self.puertos.escribir16(CONTROL, v | ARRANCAR)?;
        espera::pausa_us(100);
        let e = self.libre(EN_CICLO, plazo)?;
        self.puertos.escribir16(ESTADO, BANDERAS)?;
        if e & ERROR_PROTOCOLO != 0 {
            Err(Fallo::nuevo(Causa::Rechazado, format!("nadie contestó (estado {:#06x})", e)))
        } else if e & CHOQUE != 0 {
            Err(Fallo::nuevo(Causa::Lleno, format!("choque en el bus (estado {:#06x})", e)))
        } else if e & SIN_PLAZO != 0 {
            Err(Fallo::plazo(&format!("el aparato del SMBus (estado {:#06x})", e)))
        } else {
            Ok(())
        }
    }

    fn hacer(&self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo: &Plazo) -> Result<(), Fallo> {
        let p = &self.puertos;
        p.escribir16(DIRECCION, u16::from(direccion) << 1 | u16::from(!operacion.modifica()))?;
        match operacion {
            Operacion::Rapida => self.transaccion(RAPIDA, plazo),
            Operacion::EnviarByte(b) => {
                p.escribir8(DATO, *b)?;
                self.transaccion(BYTE, plazo)
            }
            Operacion::RecibirByte => {
                self.transaccion(BYTE, plazo)?;
                leido.push(p.leer16(DATO)? as u8);
                Ok(())
            }
            Operacion::EscribirByte(c, v) => {
                p.escribir8(COMANDO, *c)?;
                p.escribir16(DATO, u16::from(*v))?;
                self.transaccion(BYTE_CON_DATO, plazo)
            }
            Operacion::LeerByte(c) => {
                p.escribir8(COMANDO, *c)?;
                self.transaccion(BYTE_CON_DATO, plazo)?;
                leido.push(p.leer16(DATO)? as u8);
                Ok(())
            }
            Operacion::EscribirPalabra(c, v) => {
                p.escribir8(COMANDO, *c)?;
                p.escribir16(DATO, *v)?;
                self.transaccion(PALABRA, plazo)
            }
            Operacion::LeerPalabra(c) => {
                p.escribir8(COMANDO, *c)?;
                self.transaccion(PALABRA, plazo)?;
                leido.extend_from_slice(&p.leer16(DATO)?.to_le_bytes());
                Ok(())
            }
            Operacion::EscribirBloque(c, d) => {
                p.escribir8(COMANDO, *c)?;
                p.escribir16(DATO, d.len() as u16)?;
                for b in d {
                    p.escribir8(BLOQUE_DATO, *b)?;
                }
                self.transaccion(BLOQUE_SMBUS, plazo)
            }
            Operacion::LeerBloque(c) => {
                p.escribir8(COMANDO, *c)?;
                self.transaccion(BLOQUE_SMBUS, plazo)?;
                let n = usize::from(p.leer16(DATO)? & 0x3f);
                if n == 0 || n > BLOQUE {
                    return Err(Fallo::protocolo(format!("el aparato anuncia un bloque de {} bytes", n)));
                }
                for _ in 0..n {
                    leido.push(p.leer8(BLOQUE_DATO)?);
                }
                Ok(())
            }
            Operacion::EscribirI2c(..) | Operacion::LeerI2c(..) => Err(Fallo::no_soportado("bloque I²C en SMBus 1.0")),
        }
    }
}

impl Anfitrion for Amd756 {
    fn ejecutar(&mut self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo_ms: u32) -> Result<(), Fallo> {
        self.hacer(direccion, operacion, leido, &Plazo::ms(plazo_ms))
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        self.abortar()
    }
}

struct Modulo {
    bus: Arc<BusSmbus<Amd756>>,
    aparato: Aparato,
    _concesion: Option<Box<dyn Concesion>>,
}

impl Chip for Modulo {
    fn describir(&self) -> String {
        String::from("SMBus de AMD 756/8111 o nForce")
    }

    fn suspender(&mut self) -> Vec<String> {
        let _en_curso = self.bus.anfitrion.tomar();
        alloc::vec![String::from("SMBus sin transacciones en curso")]
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        Ok(alloc::vec![String::from("SMBus en D0")])
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        self.bus.anfitrion.tomar().recuperar()
    }
}

fn concedido(aparato: AparatoModulo) -> Result<PciConcedido, Fallo> {
    match aparato {
        AparatoModulo::Otro { conexion, .. } => conexion
            .downcast::<PciConcedido>()
            .map(|c| *c)
            .map_err(|_| Fallo::nuevo(Causa::Argumento, "la conexión no es un PCI con puertos concedidos")),
        _ => Err(Fallo::nuevo(
            Causa::NoSoportado,
            "este SMBus usa puertos fuera de sus BAR: el servicio tiene que concedérselos (pci-puertos)",
        )),
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, .. } = contexto;
    let (aparato, puertos, concesion, proteccion) = match aparato {
        AparatoModulo::Pci(aparato) => {
            let fabricante = aparato.config_leer(0, 2).con("fabricante")?;
            if fabricante != 0x10de {
                return Err(Fallo::no_soportado("el SMBus de AMD 756 sin que se le concedan sus puertos (pci-puertos)"));
            }
            let puertos = comun_buses::puertos::de_bar(&aparato, 1, 0x10)?;
            (aparato, puertos, None, Proteccion::Memorias)
        }
        otro => {
            let PciConcedido { aparato, concesion } = concedido(otro)?;
            if aparato.config_leer(0x41, 1).con("configuración del SMBus")? & 0x80 == 0 {
                return Err(Fallo::no_soportado("el firmware dejó sin habilitar los puertos del SMBus"));
            }
            let base = (aparato.config_leer(0x58, 2).con("base del SMBus")? as u16) & 0xff00;
            if base == 0 || base == 0xff00 {
                return Err(Fallo::no_soportado("el firmware no puso la base del SMBus"));
            }
            let puertos = concesion.puertos(base + 0xe0, 16).con("puertos del SMBus")?;
            // En los chipsets de AMD solo se lee, como en el FCH.
            (aparato, puertos, Some(concesion), Proteccion::SoloLectura)
        }
    };
    Capacidades::de(&aparato).despertar()?;
    let estado = Arc::new(Estado::default());
    let bus = Arc::new(BusSmbus::nuevo(nombre, proteccion, Amd756 { puertos }, estado.clone()));
    let buses = alloc::vec![(String::from("0"), Cosa::I2c(bus.clone()))];
    Ok(Box::new(ModuloFijo::nuevo(Modulo { bus, aparato, _concesion: concesion }, buses, estado)))
}
