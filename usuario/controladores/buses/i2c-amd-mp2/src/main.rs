//! I²C del coprocesador de sensores MP2 de AMD (`1022:15e6`): el sistema le pide
//! cada transferencia por buzones y el firmware del MP2 la hace. Son dos buses;
//! cada mensaje es una transacción con su parada.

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
use controlador::buses::i2c::{BusI2c, Tramo, pec};
use controlador::espera;
use controlador::familias::buses::{Buses, ControladorBuses};
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Capacidades, Coherente, Dma, Registros};
use controlador::{Causa, Con, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-buses-i2c-amd-mp2",
    familia: Buses,
    reglas: &[Regla::pci(0x1022, 0x15e6)],
    firmware: &[],
    iniciar: iniciar,
}

/// Buzones hacia el MP2: orden de cada bus y datos.
const ORDEN: [usize; 2] = [0x10500, 0x10504];
const DATOS: usize = 0x10508;
/// Buzones desde el MP2: el evento de cada bus.
const EVENTO: [usize; 2] = [0x10684, 0x10688];
const HABILITAR_IRQ: usize = 0x10690;

const LEER: u32 = 0;
const ESCRIBIR: u32 = 1;
const ENCENDER: u32 = 2;
const APAGAR: u32 = 3;
/// Los datos van en los buzones y no en memoria.
const EN_BUZONES: u32 = 1 << 31;
const EN_BUZONES_MAXIMO: usize = 32;
/// El campo de largo tiene 12 bits.
const MAXIMO: usize = 4095;

const BIEN: u32 = 1;
const LEIDO: u32 = 0;
const ESCRITO: u32 = 2;
const ENCENDIDO: u32 = 4;
const APAGADO: u32 = 6;

struct Mp2 {
    regs: Registros,
    bufer: Coherente,
}

/// El código de velocidad que no pasa de `hz`.
fn velocidad_codigo(hz: u32) -> u32 {
    match hz {
        0..400_000 => 0,
        400_000..1_000_000 => 1,
        1_000_000..1_400_000 => 2,
        1_400_000..3_400_000 => 3,
        _ => 4,
    }
}

impl Mp2 {
    /// Manda una orden y espera su evento; da el largo que dice el evento.
    #[allow(clippy::too_many_arguments)]
    fn pedir(&self, bus: usize, orden: u32, direccion: u16, largo: usize, velocidad: u32, quiero: u32, plazo: &Plazo) -> Result<usize, Fallo> {
        let (Some(&envio), Some(&evento)) = (ORDEN.get(bus), EVENTO.get(bus)) else {
            return Err(Fallo::nuevo(Causa::Argumento, "el MP2 tiene dos buses"));
        };
        self.regs.escribir32(evento, 0);
        let mut v = orden | (bus as u32) << 4 | u32::from(direccion & 0xff) << 8 | (largo as u32 & 0xfff) << 16;
        v |= velocidad_codigo(velocidad) << 28;
        if (orden == LEER || orden == ESCRIBIR) && largo <= EN_BUZONES_MAXIMO {
            v |= EN_BUZONES;
        }
        publicar();
        self.regs.escribir32(envio, v);
        let llego = espera::hasta(plazo.restante_us(), || self.regs.leer32(evento) != 0);
        let e = self.regs.leer32(evento);
        if e == u32::MAX {
            return Err(Fallo::ausente("el MP2"));
        }
        if !llego || e == 0 {
            return Err(Fallo::plazo("la respuesta del MP2"));
        }
        self.regs.escribir32(evento, 0);
        self.regs.escribir32(HABILITAR_IRQ, 0);
        recoger();
        let (respuesta, estado) = (e & 3, e >> 2 & 0x1f);
        if respuesta != BIEN || estado != quiero {
            // Fallo de lectura o de escritura: nadie contestó.
            let causa = if matches!(estado, 1 | 3) { Causa::Rechazado } else { Causa::Protocolo };
            return Err(Fallo::nuevo(causa, format!("el MP2 contestó {:#010x}", e)));
        }
        Ok((e >> 12 & 0xfff) as usize)
    }

    fn encender(&self, bus: usize, si: bool) -> Result<(), Fallo> {
        let (orden, quiero) = if si { (ENCENDER, ENCENDIDO) } else { (APAGAR, APAGADO) };
        self.pedir(bus, orden, 0, 0, 400_000, quiero, &Plazo::ms(500)).map(|_| ())
    }

    fn mensaje(&self, bus: usize, direccion: u16, velocidad: u32, tramo: &mut Tramo<'_>, plazo: &Plazo) -> Result<(), Fallo> {
        match tramo {
            Tramo::Escribir(d) => {
                if d.len() <= EN_BUZONES_MAXIMO {
                    for (n, trozo) in d.chunks(4).enumerate() {
                        let mut palabra = [0u8; 4];
                        palabra.iter_mut().zip(trozo).for_each(|(p, o)| *p = *o);
                        self.regs.escribir32(DATOS + n * 4, u32::from_le_bytes(palabra));
                    }
                } else {
                    self.bufer.copiar_a(0, d);
                    self.regs.escribir64(DATOS, self.bufer.bus());
                }
                self.pedir(bus, ESCRIBIR, direccion, d.len(), velocidad, ESCRITO, plazo).map(|_| ())
            }
            Tramo::Leer(d) => {
                if d.len() > EN_BUZONES_MAXIMO {
                    self.regs.escribir64(DATOS, self.bufer.bus());
                }
                let llegaron = self.pedir(bus, LEER, direccion, d.len(), velocidad, LEIDO, plazo)?;
                if llegaron != d.len() {
                    return Err(Fallo::protocolo(format!("el MP2 leyó {} bytes y se pidieron {}", llegaron, d.len())));
                }
                if d.len() <= EN_BUZONES_MAXIMO {
                    for (n, trozo) in d.chunks_mut(4).enumerate() {
                        let palabra = self.regs.leer32(DATOS + n * 4).to_le_bytes();
                        trozo.iter_mut().zip(palabra).for_each(|(t, o)| *t = o);
                    }
                } else {
                    self.bufer.copiar_de(0, d);
                }
                Ok(())
            }
        }
    }
}

struct Bus {
    nombre: String,
    numero: usize,
    /// Los dos buses comparten los buzones de datos.
    mp2: Arc<Mutex<Mp2>>,
    estado: Arc<Estado>,
}

impl BusI2c for Bus {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn velocidad_maxima(&self) -> u32 {
        3_400_000
    }

    fn tramo_maximo(&self) -> usize {
        MAXIMO
    }

    fn transferir(&self, direccion: u16, diez_bits: bool, velocidad: u32, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        self.estado.usable(&self.nombre)?;
        if diez_bits {
            return Err(Fallo::no_soportado("direcciones de 10 bits en el I²C del MP2"));
        }
        let velocidad = if velocidad == 0 { 100_000 } else { velocidad };
        let mal = tramos.iter().any(|t| {
            let n = match t {
                Tramo::Escribir(d) => d.len(),
                Tramo::Leer(d) => d.len(),
            };
            n == 0 || n > MAXIMO
        });
        if mal || direccion > 0x7f {
            return Err(Fallo::nuevo(Causa::Argumento, "el MP2 mueve de 1 a 4095 bytes a direcciones de 7 bits"));
        }
        let mp2 = self.mp2.tomar();
        let plazo = Plazo::ms(plazo_ms);
        for tramo in tramos.iter_mut() {
            mp2.mensaje(self.numero, direccion, velocidad, tramo, &plazo)
                .map_err(|f| f.en(&format!("{}: dirección {:#04x}", self.nombre, direccion)))?;
        }
        Ok(())
    }

    fn transferir_con_pec(&self, direccion: u16, velocidad: u32, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        // Cada tramo sale como un mensaje con su parada: el PEC de una lectura
        // tras escribir no cuadraría.
        let [Tramo::Escribir(datos)] = tramos else {
            return Err(Fallo::no_soportado("PEC en lecturas del I²C del MP2"));
        };
        if direccion > 0x7f || datos.is_empty() {
            return Err(Fallo::nuevo(Causa::Argumento, "escritura con PEC sin datos o a una dirección de más de 7 bits"));
        }
        let mut mensaje = datos.to_vec();
        mensaje.push(pec(pec(0, &[(direccion as u8) << 1]), datos));
        self.transferir(direccion, false, velocidad, &mut [Tramo::Escribir(&mensaje)], plazo_ms)
    }

    /// Apagar y encender el bus en el MP2.
    fn recuperar(&self) -> Result<(), Fallo> {
        self.estado.usable(&self.nombre)?;
        let mp2 = self.mp2.tomar();
        let _ = mp2.encender(self.numero, false);
        mp2.encender(self.numero, true)
    }
}

struct Modulo {
    aparato: Aparato,
    mp2: Arc<Mutex<Mp2>>,
    buses: Vec<usize>,
}

impl Chip for Modulo {
    fn describir(&self) -> String {
        format!("I²C del MP2 de AMD: buses {:?}", self.buses)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mp2 = self.mp2.tomar();
        self.buses
            .iter()
            .map(|&n| match mp2.encender(n, false) {
                Ok(()) => format!("bus {} apagado", n),
                Err(f) => format!("bus {}: {}", n, f),
            })
            .collect()
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        self.aparato.bus_maestro(true).con("bus maestro")?;
        let mp2 = self.mp2.tomar();
        for &n in &self.buses {
            mp2.encender(n, true)?;
        }
        Ok(alloc::vec![String::from("buses del MP2 encendidos")])
    }

    fn soltar(&mut self) {
        let mp2 = self.mp2.tomar();
        for &n in &self.buses {
            let _ = mp2.encender(n, false);
        }
        let _ = self.aparato.bus_maestro(false);
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, .. } = contexto;
    let aparato = aparato.pci()?;
    Capacidades::de(&aparato).despertar()?;
    let regs = Registros::bar(&aparato, 2, HABILITAR_IRQ + 16)?;
    regs.escribir32(HABILITAR_IRQ, 0);
    for e in EVENTO {
        regs.escribir32(e, 0);
    }
    let bufer = Dma::nuevo(&aparato, 64)?.coherente(MAXIMO)?;
    aparato.bus_maestro(true).con("bus maestro")?;
    let estado = Arc::new(Estado::default());
    let mp2 = Arc::new(Mutex::new(Mp2 { regs, bufer }));
    let mut presentes = Vec::new();
    let mut ofrecidos = Vec::new();
    for numero in 0..2 {
        let encendido = mp2.tomar().encender(numero, true);
        match encendido {
            Ok(()) => {
                let bus = Arc::new(Bus { nombre: format!("{}-{}", nombre, numero), numero, mp2: mp2.clone(), estado: estado.clone() });
                ofrecidos.push((format!("{}", numero), Cosa::I2c(bus)));
                presentes.push(numero);
            }
            Err(f) => estado.anotar(format!("bus {}: {}", numero, f)),
        }
    }
    if presentes.is_empty() {
        return Err(Fallo::nuevo(Causa::Protocolo, format!("el MP2 no encendió ningún bus: {}", estado.diario().join("; "))));
    }
    Ok(Box::new(ModuloFijo::nuevo(Modulo { aparato, mp2, buses: presentes }, ofrecidos, estado)))
}
