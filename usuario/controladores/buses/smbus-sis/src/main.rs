//! SMBus de SiS: los 96x, con sus puertos en el BAR 4, y los 630, 730 y 760,
//! que los tienen dentro del espacio del ACPI del puente LPC. Los registros son
//! los mismos; cambian el reloj, el final y el bloque.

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
    nombre: "ctl-buses-smbus-sis",
    familia: Buses,
    reglas: &[
        Regla::pci(0x1039, 0x0016),
        Regla::otro("pci-puertos", "1039:0008"), Regla::pci(0x1039, 0x0008),
        Regla::otro("pci-puertos", "1039:0018"), Regla::pci(0x1039, 0x0018),
        Regla::otro("pci-puertos", "1039:0964"), Regla::pci(0x1039, 0x0964),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const ESTADO: u16 = 0x00;
const CONTROL: u16 = 0x02;
const ANFITRION: u16 = 0x03;
const DIRECCION: u16 = 0x04;
const COMANDO: u16 = 0x05;
const CUENTA: u16 = 0x07;
const DATOS: u16 = 0x08;

const OCUPADO: u8 = 0x03;
const ERROR_APARATO: u8 = 0x02;
const CHOQUE: u8 = 0x04;
const FINAL: u8 = 0x0e;
const BYTE_HECHO: u8 = 0x10;
const MATAR: u8 = 0x20;
const ARRANCAR: u8 = 0x10;
const SIN_AVISO_DE_PLAZO: u8 = 0x40;
const RELOJ: u8 = 0x20;
const RAPIDA: u8 = 0;
const BYTE: u8 = 1;
const BYTE_CON_DATO: u8 = 2;
const PALABRA: u8 = 3;
const BLOQUE_SMBUS: u8 = 5;

struct Sis {
    puertos: Box<dyn PuertosEs>,
    /// La familia 630; si no, la 96x.
    antiguo: bool,
}

impl Sis {
    fn leer(&self, r: u16) -> Result<u8, Fallo> {
        self.puertos.leer8(r)
    }

    fn escribir(&self, r: u16, v: u8) -> Result<(), Fallo> {
        self.puertos.escribir8(r, v)
    }

    fn arrancar(&self, orden: u8) -> Result<(), Fallo> {
        if self.leer(CONTROL)? & OCUPADO != 0 {
            self.escribir(ANFITRION, MATAR)?;
            if self.leer(CONTROL)? & OCUPADO != 0 {
                return Err(Fallo::nuevo(Causa::Lleno, "el SMBus sigue ocupado"));
            }
        }
        if self.antiguo {
            let reloj = self.leer(CONTROL)?;
            self.escribir(CONTROL, reloj & !SIN_AVISO_DE_PLAZO)?;
        } else {
            self.escribir(CONTROL, RELOJ)?;
        }
        let e = self.leer(ESTADO)?;
        self.escribir(ESTADO, e & 0x1e)?;
        self.escribir(ANFITRION, ARRANCAR | orden)
    }

    /// Espera a alguno de los bits de `quiero`; devuelve el estado.
    fn esperar(&self, quiero: u8, plazo: &Plazo) -> Result<u8, Fallo> {
        let mut e = 0;
        let llego = espera::hasta(plazo.restante_us(), || match self.leer(ESTADO) {
            Ok(v) => {
                e = v;
                v & quiero != 0
            }
            Err(_) => false,
        });
        if !llego {
            self.escribir(ANFITRION, MATAR)?;
            return Err(Fallo::plazo(&format!("el SMBus (estado {:#04x})", e)));
        }
        if e & ERROR_APARATO != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("nadie contestó (estado {:#04x})", e)));
        }
        if e & CHOQUE != 0 {
            return Err(Fallo::nuevo(Causa::Lleno, format!("choque en el bus (estado {:#04x})", e)));
        }
        Ok(e)
    }

    /// Borra lo que quedó puesto, haya salido bien o mal.
    fn terminar(&self) -> Result<(), Fallo> {
        let e = if self.antiguo { 0xff } else { self.leer(ESTADO)? };
        self.escribir(ESTADO, e)
    }

    fn simple(&self, orden: u8, plazo: &Plazo) -> Result<(), Fallo> {
        self.arrancar(orden)?;
        let r = self.esperar(FINAL, plazo).map(|_| ());
        self.terminar()?;
        r
    }

    /// El bloque de la familia 630, por una ventana de 8 bytes.
    fn leer_bloque(&self, leido: &mut Vec<u8>, plazo: &Plazo) -> Result<(), Fallo> {
        self.arrancar(BLOQUE_SMBUS)?;
        let mut total = 0usize;
        let r = loop {
            if let Err(f) = self.esperar(FINAL | BYTE_HECHO, plazo) {
                break Err(f);
            }
            if total == 0 {
                total = usize::from(self.leer(CUENTA)?);
                if total == 0 || total > BLOQUE {
                    break Err(Fallo::protocolo(format!("el aparato anuncia un bloque de {} bytes", total)));
                }
            }
            for n in 0..(total - leido.len()).min(8) {
                leido.push(self.leer(DATOS + n as u16)?);
            }
            self.escribir(ESTADO, BYTE_HECHO)?;
            if leido.len() >= total {
                break Ok(());
            }
        };
        self.terminar()?;
        r
    }

    fn hacer(&self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo: &Plazo) -> Result<(), Fallo> {
        self.escribir(DIRECCION, direccion << 1 | u8::from(!operacion.modifica()))?;
        match operacion {
            Operacion::Rapida => self.simple(RAPIDA, plazo),
            Operacion::EnviarByte(b) => {
                self.escribir(COMANDO, *b)?;
                self.simple(BYTE, plazo)
            }
            Operacion::RecibirByte => {
                self.simple(BYTE, plazo)?;
                leido.push(self.leer(DATOS)?);
                Ok(())
            }
            Operacion::EscribirByte(c, v) => {
                self.escribir(COMANDO, *c)?;
                self.escribir(DATOS, *v)?;
                self.simple(BYTE_CON_DATO, plazo)
            }
            Operacion::LeerByte(c) => {
                self.escribir(COMANDO, *c)?;
                self.simple(BYTE_CON_DATO, plazo)?;
                leido.push(self.leer(DATOS)?);
                Ok(())
            }
            Operacion::EscribirPalabra(c, v) => {
                self.escribir(COMANDO, *c)?;
                let [bajo, alto] = v.to_le_bytes();
                self.escribir(DATOS, bajo)?;
                self.escribir(DATOS + 1, alto)?;
                self.simple(PALABRA, plazo)
            }
            Operacion::LeerPalabra(c) => {
                self.escribir(COMANDO, *c)?;
                self.simple(PALABRA, plazo)?;
                leido.push(self.leer(DATOS)?);
                leido.push(self.leer(DATOS + 1)?);
                Ok(())
            }
            Operacion::EscribirBloque(c, d) if self.antiguo && d.len() <= 8 => {
                self.escribir(COMANDO, *c)?;
                self.escribir(CUENTA, d.len() as u8)?;
                for (n, b) in d.iter().enumerate() {
                    self.escribir(DATOS + n as u16, *b)?;
                }
                self.arrancar(BLOQUE_SMBUS)?;
                let r = self.esperar(FINAL | BYTE_HECHO, plazo).map(|_| ());
                self.terminar()?;
                r
            }
            Operacion::LeerBloque(c) if self.antiguo => {
                self.escribir(COMANDO, *c)?;
                self.leer_bloque(leido, plazo)
            }
            Operacion::EscribirBloque(..) | Operacion::LeerBloque(_) | Operacion::EscribirI2c(..) | Operacion::LeerI2c(..) => {
                Err(Fallo::no_soportado("ese bloque en este SMBus de SiS"))
            }
        }
    }
}

impl Anfitrion for Sis {
    fn ejecutar(&mut self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo_ms: u32) -> Result<(), Fallo> {
        self.hacer(direccion, operacion, leido, &Plazo::ms(plazo_ms))
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        self.escribir(ANFITRION, MATAR)?;
        self.escribir(ESTADO, 0x1e)
    }
}

struct Modulo {
    bus: Arc<BusSmbus<Sis>>,
    aparato: Aparato,
    _concesion: Option<Box<dyn Concesion>>,
}

impl Chip for Modulo {
    fn describir(&self) -> String {
        String::from("SMBus de SiS")
    }

    fn suspender(&mut self) -> Vec<String> {
        let _en_curso = self.bus.anfitrion.tomar();
        alloc::vec![String::from("SMBus sin transacciones en curso")]
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        if self.bus.anfitrion.tomar().antiguo {
            encender_acpi(&self.aparato)?;
        }
        Ok(alloc::vec![String::from("SMBus en D0")])
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        self.bus.anfitrion.tomar().recuperar()
    }
}

/// El puente tiene que decodificar su espacio del ACPI.
fn encender_acpi(aparato: &Aparato) -> Result<(), Fallo> {
    let v = aparato.config_leer(0x40, 1).con("control del BIOS de SiS")?;
    if v & 0x80 == 0 {
        aparato.config_escribir(0x40, 1, v | 0x80).con("control del BIOS de SiS")?;
    }
    Ok(())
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
    let (aparato, puertos, antiguo, concesion) = match aparato {
        AparatoModulo::Pci(aparato) => {
            Capacidades::de(&aparato).despertar()?;
            let puertos = comun_buses::puertos::de_bar(&aparato, 4, 0x10)?;
            (aparato, puertos, false, None)
        }
        otro => {
            let PciConcedido { aparato, concesion } = concedido(otro)?;
            // Los del 760 están en otro sitio que los del 630 y el 730.
            let desplazamiento = if concesion.hay_pci(0x1039, 0x0760)? {
                0xe0
            } else if concesion.hay_pci(0x1039, 0x0630)? || concesion.hay_pci(0x1039, 0x0730)? {
                0x80
            } else {
                return Err(Fallo::no_soportado("un SMBus de SiS en un equipo que no es 630, 730 ni 760"));
            };
            encender_acpi(&aparato)?;
            let acpi = aparato.config_leer(0x74, 2).con("base del ACPI de SiS")? as u16;
            if acpi == 0 || acpi == 0xffff {
                return Err(Fallo::no_soportado("el firmware no puso la base del ACPI de SiS"));
            }
            let puertos = concesion.puertos(acpi.saturating_add(desplazamiento), 20).con("puertos del SMBus")?;
            (aparato, puertos, true, Some(concesion))
        }
    };
    let estado = Arc::new(Estado::default());
    let anfitrion = Sis { puertos, antiguo };
    let bus = Arc::new(BusSmbus::nuevo(nombre, Proteccion::Memorias, anfitrion, estado.clone()));
    let buses = alloc::vec![(String::from("0"), Cosa::I2c(bus.clone()))];
    Ok(Box::new(ModuloFijo::nuevo(Modulo { bus, aparato, _concesion: concesion }, buses, estado)))
}
