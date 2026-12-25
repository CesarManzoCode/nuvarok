//! La memoria flash del firmware tras el SPI del PCH (Broxton y Cannon Point en
//! adelante), **solo para leer**, por el secuenciador de hardware. Se ofrece como
//! un bus SPI que entiende las órdenes de lectura de una flash; este módulo no
//! sabe pedir ningún ciclo que escriba o borre.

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
use controlador::buses::spi::{BusSpi, ModoSpi, Tramo};
use controlador::espera;
use controlador::familias::buses::{Buses, ControladorBuses};
use controlador::pci::{Capacidades, Registros};
use controlador::{Causa, Contexto, Fallo, Regla};

macro_rules! reglas_intel {
    ($($id:literal),* $(,)?) => { &[$(Regla::pci(0x8086, $id)),*] };
}

controlador::modulo! {
    nombre: "ctl-buses-spi-intel-flash",
    familia: Buses,
    reglas: reglas_intel![
        0x02a4, 0x06a4, 0x18e0, 0x19e0, 0x1bca, 0x34a4, 0x38a4, 0x43a4, 0x4b24, 0x4d23, 0x4da4, 0x51a4,
        0x54a4, 0x5794, 0x5825, 0x6e24, 0x7723, 0x7a24, 0x7aa4, 0x7e23, 0x7f24, 0x9d24, 0x9da4, 0xa0a4,
        0xa1a4, 0xa224, 0xa2a4, 0xa324, 0xa3a4, 0xa823, 0xd323, 0xe323, 0xe423,
    ],
    firmware: &[],
    iniciar: iniciar,
}

const ESTADO: usize = 0x04;
const DIRECCION: usize = 0x08;
const DATOS: usize = 0x10;
const REGIONES: usize = 0x54;

const HECHO: u32 = 1;
const ERROR: u32 = 1 << 1;
const PROHIBIDO: u32 = 1 << 2;
const EN_CURSO: u32 = 1 << 5;
const ARRANCAR: u32 = 1 << 16;
const CICLO: u32 = 0xf << 17;
const CICLO_LEER: u32 = 0;
const CICLO_ID: u32 = 6 << 17;
const CICLO_ESTADO: u32 = 8 << 17;
const CUENTA: u32 = 0x3f << 24;
const AVISAR_SMI: u32 = 1 << 31;

struct Secuenciador {
    regs: Registros,
}

impl Secuenciador {
    /// Un ciclo de solo lectura de hasta 64 bytes.
    fn ciclo(&self, ciclo: u32, direccion: u32, salida: &mut [u8], plazo: &Plazo) -> Result<(), Fallo> {
        let libre = espera::hasta(plazo.restante_us(), || self.regs.leer32(ESTADO) & EN_CURSO == 0);
        if !libre {
            return Err(Fallo::plazo("que el secuenciador de la flash quede libre"));
        }
        self.regs.escribir32(DIRECCION, direccion);
        let largo = salida.len().clamp(1, 64) as u32;
        let v = self.regs.leer32(ESTADO) & !(CICLO | CUENTA | AVISAR_SMI);
        self.regs.escribir32(ESTADO, v | HECHO | ERROR | PROHIBIDO | (largo - 1) << 24 | ciclo | ARRANCAR);
        let listo = espera::hasta(plazo.restante_us(), || self.regs.leer32(ESTADO) & (HECHO | ERROR) != 0);
        let e = self.regs.leer32(ESTADO);
        if !listo {
            return Err(Fallo::plazo(&format!("el ciclo de la flash (HSFSTS = {:#010x})", e)));
        }
        if e & (ERROR | PROHIBIDO) != 0 {
            return Err(Fallo::nuevo(
                Causa::Rechazado,
                format!("el chipset negó la lectura de {:#x} (HSFSTS = {:#010x}): región protegida", direccion, e),
            ));
        }
        for (n, trozo) in salida.chunks_mut(4).enumerate().take(16) {
            let v = self.regs.leer32(DATOS + n * 4).to_le_bytes();
            trozo.iter_mut().zip(v).for_each(|(d, o)| *d = o);
        }
        Ok(())
    }
}

struct Bus {
    nombre: String,
    seq: Mutex<Secuenciador>,
    estado: Arc<Estado>,
}

impl BusSpi for Bus {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn velocidad_maxima(&self) -> u32 {
        // La del reloj la fija el firmware en el descriptor.
        50_000_000
    }

    fn selecciones(&self) -> u8 {
        1
    }

    fn maximo(&self) -> usize {
        usize::MAX
    }

    /// Entiende `9F` (identificador), `05` (estado) y las lecturas `03`, `0B`
    /// (3 bytes de dirección), `13` y `0C` (4 bytes).
    fn transferir(&self, seleccion: u8, _modo: &ModoSpi, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        self.estado.usable(&self.nombre)?;
        if seleccion != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "la flash es la selección 0"));
        }
        let mut orden: Vec<u8> = Vec::new();
        let mut lecturas: Vec<&mut [u8]> = Vec::new();
        for t in tramos.iter_mut() {
            match t {
                Tramo::Escribir(d) if lecturas.is_empty() && orden.len() + d.len() <= 8 => orden.extend_from_slice(d),
                Tramo::Leer(d) => lecturas.push(&mut **d),
                Tramo::Pausa(_) => {}
                _ => return Err(Fallo::nuevo(Causa::Rechazado, "la flash del firmware es de solo lectura")),
            }
        }
        let direccion = |n: usize| {
            orden.get(1..1 + n).map(|b| b.iter().fold(0u32, |a, b| a << 8 | u32::from(*b)))
        };
        let (ciclo, desde) = match orden.first() {
            Some(0x9f) => (CICLO_ID, Some(0)),
            Some(0x05) => (CICLO_ESTADO, Some(0)),
            Some(0x03 | 0x0b) => (CICLO_LEER, direccion(3)),
            Some(0x13 | 0x0c) => (CICLO_LEER, direccion(4)),
            _ => return Err(Fallo::nuevo(Causa::Rechazado, "solo órdenes de lectura sobre la flash del firmware")),
        };
        let mut en = desde.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "a la orden le faltan bytes de dirección"))?;
        let plazo = Plazo::ms(plazo_ms);
        let seq = self.seq.tomar();
        for mut resto in lecturas {
            while !resto.is_empty() {
                // Sin cruzar un múltiplo de 64, así tampoco uno de 4 KiB.
                let cabe = if ciclo == CICLO_LEER { 64 - en as usize % 64 } else { 64 };
                let n = cabe.min(resto.len());
                let (ahora, despues) = resto.split_at_mut(n);
                seq.ciclo(ciclo, en, ahora, &plazo).map_err(|f| f.en(&self.nombre))?;
                if ciclo == CICLO_LEER {
                    en = en.wrapping_add(n as u32);
                }
                resto = despues;
            }
        }
        Ok(())
    }
}

struct Modulo {
    bus: Arc<Bus>,
    aparato: Aparato,
    regiones: String,
}

impl Chip for Modulo {
    fn describir(&self) -> String {
        format!("Flash del firmware por el SPI del PCH (solo lectura)\n{}", self.regiones)
    }

    fn suspender(&mut self) -> Vec<String> {
        let _en_curso = self.bus.seq.tomar();
        alloc::vec![String::from("sin lecturas en curso")]
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        Ok(alloc::vec![String::from("SPI de la flash en D0")])
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, nombre, .. } = contexto;
    let aparato = aparato.pci()?;
    let estado = Arc::new(Estado::default());
    Capacidades::de(&aparato).despertar()?;
    let regs = Registros::bar(&aparato, 0, 0x100)?;
    if regs.leer32(ESTADO) == u32::MAX {
        return Err(Fallo::ausente("el SPI de la flash"));
    }
    let mut regiones = String::new();
    for n in 0..6 {
        let v = regs.leer32(REGIONES + n * 4);
        let base = (v & 0x7fff) << 12;
        let limite = (v >> 16 & 0x7fff) << 12 | 0xfff;
        if limite > base {
            regiones.push_str(&format!("región {}: {:#x}..={:#x}\n", n, base, limite));
        }
    }
    let bus = Arc::new(Bus { nombre, seq: Mutex::new(Secuenciador { regs }), estado: estado.clone() });
    let buses = alloc::vec![(String::from("0"), Cosa::Spi(bus.clone()))];
    Ok(Box::new(ModuloFijo::nuevo(Modulo { bus, aparato, regiones }, buses, estado)))
}
