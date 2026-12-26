//! SMBus con registros de la familia PIIX4: el FCH de AMD y Hygon (y los SB de
//! ATI), el PIIX4 de Intel, ServerWorks y los de VIA. Sus puertos no están en un
//! BAR: hace falta que el servicio los conceda (`buses::concesion`).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::sinc::Mutex;
use comun_buses::Estado;
use comun_buses::espera::Plazo;
use comun_buses::fijo::{Chip, Cosa, ModuloFijo};
use comun_buses::smbus::{Anfitrion, BLOQUE, BusSmbus, Operacion, Proteccion};
use controlador::buses::acpi::PuertosEs;
use controlador::buses::concesion::{Concesion, PciConcedido};
use controlador::familias::buses::{Buses, ControladorBuses};
use controlador::modulo::AparatoModulo;
use controlador::pci::Registros;
use controlador::{Causa, Con, Contexto, Fallo, Regla, espera};

const AMD: u16 = 0x1022;
const ATI: u16 = 0x1002;
const HYGON: u16 = 0x1d94;
const HUDSON2: u16 = 0x780b;
const FCH: u16 = 0x790b;
const SBX00: u16 = 0x4385;
const VIA: u16 = 0x1106;

macro_rules! reglas_smbus {
    ($($f:literal:$a:literal = $texto:literal),* $(,)?) => {
        &[$(Regla::otro("pci-puertos", $texto), Regla::pci($f, $a)),*]
    };
}

controlador::modulo! {
    nombre: "ctl-buses-smbus-piix4",
    familia: Buses,
    reglas: reglas_smbus![
        0x1022:0x790b = "1022:790b", 0x1022:0x780b = "1022:780b", 0x1d94:0x790b = "1d94:790b",
        0x1002:0x4385 = "1002:4385", 0x1002:0x4353 = "1002:4353", 0x1002:0x4363 = "1002:4363",
        0x1002:0x4372 = "1002:4372", 0x8086:0x7113 = "8086:7113", 0x8086:0x719b = "8086:719b",
        0x1166:0x0200 = "1166:0200", 0x1166:0x0201 = "1166:0201", 0x1166:0x0203 = "1166:0203",
        0x1166:0x0205 = "1166:0205", 0x1106:0x3050 = "1106:3050", 0x1106:0x3051 = "1106:3051",
        0x1106:0x3057 = "1106:3057", 0x1106:0x8235 = "1106:8235", 0x1106:0x3074 = "1106:3074",
        0x1106:0x3147 = "1106:3147", 0x1106:0x3177 = "1106:3177", 0x1106:0x3227 = "1106:3227",
        0x1106:0x3337 = "1106:3337", 0x1106:0x3372 = "1106:3372", 0x1106:0x3287 = "1106:3287",
        0x1106:0x8324 = "1106:8324", 0x1106:0x8353 = "1106:8353", 0x1106:0x8409 = "1106:8409",
        0x1106:0x8410 = "1106:8410", 0x1166:0x0408 = "1166:0408", 0x1055:0x9463 = "1055:9463",
    ],
    firmware: &[],
    iniciar: iniciar,
}

const ESTADO: u16 = 0;
const CONTROL: u16 = 2;
const COMANDO: u16 = 3;
const DIRECCION: u16 = 4;
const DATO0: u16 = 5;
const DATO1: u16 = 6;
const BLOQUE_DATO: u16 = 7;
/// Semáforo con el microcontrolador del chipset (solo de SB800 en adelante).
const SEMAFORO: u16 = 8;
const PUERTOS: u16 = 9;

const OCUPADO: u8 = 1;
const ERROR_APARATO: u8 = 1 << 2;
const ERROR_BUS: u8 = 1 << 3;
const FALLIDO: u8 = 1 << 4;
const MATAR: u8 = 1 << 1;
const RAPIDA: u8 = 0x00;
const BYTE: u8 = 0x04;
const BYTE_CON_DATO: u8 = 0x08;
const PALABRA: u8 = 0x0c;
const BLOQUE_SMBUS: u8 = 0x14;
const ARRANCAR: u8 = 0x40;
const PEDIR_SEMAFORO: u8 = 0x10;
const DEJAR_SEMAFORO: u8 = 0x20;

/// Índice y dato de los registros de energía del FCH.
const FCH_INDICE: u16 = 0xcd6;
/// Su ventana en memoria, desde las revisiones que la traen.
const FCH_MEMORIA: u64 = 0xfed8_0000;
const FCH_MEMORIA_PM: usize = 0x300;

/// Cómo se llega a los registros de energía del FCH.
enum Energia {
    Puertos(Box<dyn PuertosEs>),
    Memoria(Registros),
}

impl Energia {
    fn leer(&self, registro: u8) -> Result<u8, Fallo> {
        match self {
            Energia::Puertos(p) => {
                p.escribir8(0, registro)?;
                p.leer8(1)
            }
            Energia::Memoria(m) => Ok(m.leer8(FCH_MEMORIA_PM + usize::from(registro))),
        }
    }

    fn escribir(&self, registro: u8, valor: u8) -> Result<(), Fallo> {
        match self {
            Energia::Puertos(p) => {
                p.escribir8(0, registro)?;
                p.escribir8(1, valor)
            }
            Energia::Memoria(m) => {
                m.escribir8(FCH_MEMORIA_PM + usize::from(registro), valor);
                Ok(())
            }
        }
    }
}

/// El selector de la salida del controlador principal.
struct Selector {
    energia: Energia,
    registro: u8,
    mascara: u8,
    desplazamiento: u8,
}

struct Motor {
    puertos: Box<dyn PuertosEs>,
    selector: Option<Arc<Mutex<Selector>>>,
    salida: u8,
    semaforo: bool,
}

impl Motor {
    fn leer(&self, r: u16) -> Result<u8, Fallo> {
        self.puertos.leer8(r)
    }

    fn escribir(&self, r: u16, v: u8) -> Result<(), Fallo> {
        self.puertos.escribir8(r, v)
    }

    fn matar(&self) -> Result<(), Fallo> {
        self.escribir(CONTROL, MATAR)?;
        espera::pausa_ms(2);
        self.escribir(CONTROL, 0)?;
        self.escribir(ESTADO, 0x1e)
    }

    fn transaccion(&self, protocolo: u8, plazo: &Plazo) -> Result<(), Fallo> {
        let antes = self.leer(ESTADO)?;
        if antes == 0xff {
            return Err(Fallo::ausente("el SMBus"));
        }
        if antes != 0 {
            self.escribir(ESTADO, antes)?;
            if self.leer(ESTADO)? & OCUPADO != 0 {
                return Err(Fallo::nuevo(Causa::Lleno, format!("el SMBus sigue ocupado (estado {:#04x})", antes)));
            }
        }
        self.escribir(CONTROL, protocolo)?;
        self.escribir(CONTROL, protocolo | ARRANCAR)?;
        // Una transferencia dura al menos un byte a 100 kHz.
        espera::pausa_us(100);
        loop {
            let e = self.leer(ESTADO)?;
            if e & OCUPADO == 0 && e != 0 {
                self.escribir(ESTADO, e)?;
                return if e & ERROR_APARATO != 0 {
                    Err(Fallo::nuevo(Causa::Rechazado, format!("nadie contestó (estado {:#04x})", e)))
                } else if e & ERROR_BUS != 0 {
                    Err(Fallo::nuevo(Causa::Lleno, format!("choque en el bus (estado {:#04x})", e)))
                } else if e & FALLIDO != 0 {
                    Err(Fallo::protocolo(format!("la transacción falló (estado {:#04x})", e)))
                } else {
                    Ok(())
                };
            }
            if plazo.vencido() {
                self.matar()?;
                return Err(Fallo::plazo(&format!("el SMBus (estado {:#04x})", e)));
            }
            espera::pausa_us(100);
        }
    }

    fn hacer(&self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo: &Plazo) -> Result<(), Fallo> {
        let leer = !operacion.modifica();
        self.escribir(DIRECCION, direccion << 1 | u8::from(leer))?;
        match operacion {
            Operacion::Rapida => self.transaccion(RAPIDA, plazo),
            Operacion::EnviarByte(b) => {
                self.escribir(COMANDO, *b)?;
                self.transaccion(BYTE, plazo)
            }
            Operacion::RecibirByte => {
                self.transaccion(BYTE, plazo)?;
                leido.push(self.leer(DATO0)?);
                Ok(())
            }
            Operacion::EscribirByte(c, v) => {
                self.escribir(COMANDO, *c)?;
                self.escribir(DATO0, *v)?;
                self.transaccion(BYTE_CON_DATO, plazo)
            }
            Operacion::LeerByte(c) => {
                self.escribir(COMANDO, *c)?;
                self.transaccion(BYTE_CON_DATO, plazo)?;
                leido.push(self.leer(DATO0)?);
                Ok(())
            }
            Operacion::EscribirPalabra(c, v) => {
                self.escribir(COMANDO, *c)?;
                let [bajo, alto] = v.to_le_bytes();
                self.escribir(DATO0, bajo)?;
                self.escribir(DATO1, alto)?;
                self.transaccion(PALABRA, plazo)
            }
            Operacion::LeerPalabra(c) => {
                self.escribir(COMANDO, *c)?;
                self.transaccion(PALABRA, plazo)?;
                leido.push(self.leer(DATO0)?);
                leido.push(self.leer(DATO1)?);
                Ok(())
            }
            Operacion::EscribirBloque(c, d) => {
                self.escribir(COMANDO, *c)?;
                self.escribir(DATO0, d.len() as u8)?;
                // Leer el control rebobina el puntero del búfer.
                let _ = self.leer(CONTROL)?;
                for b in d {
                    self.escribir(BLOQUE_DATO, *b)?;
                }
                self.transaccion(BLOQUE_SMBUS, plazo)
            }
            Operacion::LeerBloque(c) => {
                self.escribir(COMANDO, *c)?;
                self.transaccion(BLOQUE_SMBUS, plazo)?;
                let n = usize::from(self.leer(DATO0)?);
                if n == 0 || n > BLOQUE {
                    return Err(Fallo::protocolo(format!("el aparato anuncia un bloque de {} bytes", n)));
                }
                let _ = self.leer(CONTROL)?;
                for _ in 0..n {
                    leido.push(self.leer(BLOQUE_DATO)?);
                }
                Ok(())
            }
            Operacion::EscribirI2c(..) | Operacion::LeerI2c(..) => Err(Fallo::no_soportado("bloque I²C en este SMBus")),
        }
    }
}

impl Anfitrion for Motor {
    fn ejecutar(&mut self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo_ms: u32) -> Result<(), Fallo> {
        let plazo = Plazo::ms(plazo_ms);
        // Las salidas comparten el controlador: el selector se toma entero.
        let selector = self.selector.as_ref().map(|s| s.tomar());
        if self.semaforo {
            let libre = espera::hasta(plazo.restante_us().min(500_000), || {
                let Ok(v) = self.leer(SEMAFORO) else { return false };
                let _ = self.escribir(SEMAFORO, v | PEDIR_SEMAFORO);
                self.leer(SEMAFORO).is_ok_and(|v| v & PEDIR_SEMAFORO != 0)
            });
            if !libre {
                return Err(Fallo::nuevo(Causa::Lleno, "el SMBus lo tiene el microcontrolador del chipset"));
            }
        }
        let anterior = match &selector {
            Some(s) => {
                let v = s.energia.leer(s.registro)?;
                s.energia.escribir(s.registro, v & !s.mascara | (self.salida << s.desplazamiento) & s.mascara)?;
                Some(v)
            }
            None => None,
        };
        let r = self.hacer(direccion, operacion, leido, &plazo);
        if let (Some(s), Some(v)) = (&selector, anterior) {
            s.energia.escribir(s.registro, v)?;
        }
        if self.semaforo {
            let v = self.leer(SEMAFORO)?;
            self.escribir(SEMAFORO, v | DEJAR_SEMAFORO)?;
        }
        r
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        self.matar()
    }
}

struct Modulo {
    buses: Vec<Arc<BusSmbus<Motor>>>,
    _aparato: Aparato,
    _concesion: Box<dyn Concesion>,
}

impl Chip for Modulo {
    fn describir(&self) -> String {
        format!("SMBus PIIX4: {} salidas", self.buses.len())
    }

    fn suspender(&mut self) -> Vec<String> {
        for bus in &self.buses {
            let _en_curso = bus.anfitrion.tomar();
        }
        alloc::vec![String::from("SMBus sin transacciones en curso")]
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        // La dirección y la habilitación las repone el firmware.
        for bus in &self.buses {
            let m = bus.anfitrion.tomar();
            if m.leer(ESTADO)? == 0xff {
                return Err(Fallo::ausente("el SMBus al despertar"));
            }
        }
        Ok(alloc::vec![String::from("el SMBus contesta")])
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        for bus in &self.buses {
            bus.anfitrion.tomar().recuperar()?;
        }
        Ok(())
    }
}

/// La base y las salidas de un SMBus del FCH (SB800 en adelante).
fn fch(
    fabricante: u16,
    id: u16,
    revision: u8,
    concesion: &dyn Concesion,
    estado: &Estado,
) -> Result<Vec<(String, Motor)>, Fallo> {
    let en_memoria = id == FCH && fabricante == AMD && revision >= 0x51;
    let energia = || -> Result<Energia, Fallo> {
        Ok(if en_memoria {
            let memoria = concesion.memoria(FCH_MEMORIA, 0x1000).con("registros de energía del FCH")?;
            Energia::Memoria(Registros::de(memoria, 0x1000)?)
        } else {
            Energia::Puertos(concesion.puertos(FCH_INDICE, 2).con("puertos 0xCD6 del FCH")?)
        })
    };
    let e = energia()?;
    let nuevo = fabricante == HYGON && id == FCH
        || fabricante == AMD && (id == FCH && revision >= 0x49 || id == HUDSON2 && revision >= 0x41);
    let base_de = |auxiliar: bool| -> Result<Option<u16>, Fallo> {
        let registro = if nuevo { 0x00 } else if auxiliar { 0x28 } else { 0x2c };
        let bajo = e.leer(registro)?;
        let alto = e.leer(registro + 1)?;
        let (encendido, base) = if nuevo {
            let base = u16::from(alto) << 8;
            (bajo & 0x10 != 0, if auxiliar { base | 0x20 } else { base })
        } else {
            (bajo & 1 != 0, (u16::from(alto) << 8 | u16::from(bajo)) & 0xffe0)
        };
        Ok((encendido && base != 0 && alto != 0xff).then_some(base))
    };
    let Some(base) = base_de(false)? else {
        return Err(Fallo::nuevo(Causa::NoSoportado, "el firmware dejó el SMBus del FCH sin habilitar"));
    };
    let kerncz = id == FCH || id == HUDSON2 && revision >= 0x1f;
    let (registro, mascara, desplazamiento, salidas) = if kerncz {
        (0x02, 0x18, 3, 2u8)
    } else if fabricante == AMD {
        (0x2e, 0x06, 1, 4)
    } else {
        // En los SB de ATI un bit dice cuál de los dos registros manda.
        (if e.leer(0x2f)? & 1 != 0 { 0x2e } else { 0x2c }, 0x06, 1, 4)
    };
    let selector = Arc::new(Mutex::new(Selector { energia: energia()?, registro, mascara, desplazamiento }));
    let mut motores = Vec::new();
    for salida in 0..salidas {
        let puertos = concesion.puertos(base, PUERTOS).con("puertos del SMBus")?;
        motores.push((format!("{}", salida), Motor { puertos, selector: Some(selector.clone()), salida, semaforo: true }));
    }
    estado.anotar(format!("SMBus del FCH en {:#x}, revisión {:#x}, {} salidas", base, revision, salidas));
    if let Some(base) = base_de(true)? {
        match concesion.puertos(base, PUERTOS) {
            Ok(puertos) => {
                motores.push((String::from("auxiliar"), Motor { puertos, selector: None, salida: 0, semaforo: false }));
                estado.anotar(format!("SMBus auxiliar en {:#x}", base));
            }
            Err(f) => estado.anotar(format!("sin el SMBus auxiliar en {:#x}: {}", base, f)),
        }
    }
    Ok(motores)
}

/// Los que dan su base en la configuración PCI (PIIX4, ServerWorks, VIA).
fn por_configuracion(aparato: &Aparato, fabricante: u16, id: u16, concesion: &dyn Concesion, estado: &Estado) -> Result<Vec<(String, Motor)>, Fallo> {
    let registro = match (fabricante, id) {
        // Los VIA hasta el VT8231 en 0x90; los siguientes en 0xD0.
        (VIA, 0x3050 | 0x3051 | 0x3057 | 0x8235) => 0x90,
        (VIA, _) => 0xd0,
        _ => 0x90,
    };
    let mut base = aparato.config_leer(registro, 2).con("base del SMBus")? as u16;
    let mut registro_cfg = 0xd2;
    if fabricante == VIA && base & 1 == 0 && id == 0x3050 {
        base = aparato.config_leer(0x80, 2).con("base del SMBus")? as u16;
        registro_cfg = 0x84;
    }
    let base = base & 0xfff0;
    let cfg = aparato.config_leer(registro_cfg, 1).con("configuración del SMBus")? as u8;
    if base == 0 || cfg & 1 == 0 {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            format!("el firmware dejó el SMBus sin habilitar (base {:#x}, configuración {:#04x})", base, cfg),
        ));
    }
    let puertos = concesion.puertos(base, PUERTOS).con("puertos del SMBus")?;
    estado.anotar(format!("SMBus en {:#x}", base));
    Ok(alloc::vec![(String::from("0"), Motor { puertos, selector: None, salida: 0, semaforo: false })])
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, .. } = contexto;
    let concedido = match aparato {
        AparatoModulo::Otro { conexion, .. } => *conexion
            .downcast::<PciConcedido>()
            .map_err(|_| Fallo::nuevo(Causa::Argumento, "la conexión no es un PCI con puertos concedidos"))?,
        _ => {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                "este SMBus usa puertos fuera de sus BAR: el servicio tiene que concedérselos (pci-puertos)",
            ));
        }
    };
    let PciConcedido { aparato, concesion } = concedido;
    let leer = |d, n| aparato.config_leer(d, n).con("AparatoConfigLeer");
    let fabricante = leer(0x00, 2)? as u16;
    let id = leer(0x02, 2)? as u16;
    let revision = leer(0x08, 1)? as u8;
    let estado = Arc::new(Estado::default());
    let de_fch = fabricante == AMD || fabricante == HYGON || fabricante == ATI && id == SBX00 && revision >= 0x40;
    let motores = if de_fch {
        fch(fabricante, id, revision, &*concesion, &estado)?
    } else {
        por_configuracion(&aparato, fabricante, id, &*concesion, &estado)?
    };
    // En el FCH están las memorias y los reguladores de la placa: solo se lee.
    let proteccion = if de_fch { Proteccion::SoloLectura } else { Proteccion::Memorias };
    let mut buses = Vec::new();
    let mut ofrecidos = Vec::new();
    for (lugar, motor) in motores {
        let bus = Arc::new(BusSmbus::nuevo(format!("{}-{}", nombre, lugar), proteccion, motor, estado.clone()));
        ofrecidos.push((lugar, Cosa::I2c(bus.clone())));
        buses.push(bus);
    }
    let modulo = Modulo { buses, _aparato: aparato, _concesion: concesion };
    Ok(Box::new(ModuloFijo::nuevo(modulo, ofrecidos, estado)))
}
