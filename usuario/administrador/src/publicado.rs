//! Los aparatos que no son PCI: qué es uno, cómo se publica y cómo se toma.
//!
//! # Publicar
//! El servicio de un bus (USB, los buses del equipo, HD Audio…) publica cada
//! aparato que cuelga de él con `Cliente::publicar`, y le da al administrador un
//! extremo de canal: el **proveedor**. Los aparatos ACPI los publica el propio
//! administrador, desde el núcleo.
//!
//! # Tomar
//! Cuando un cliente pide uno (`Cliente::tomar`), el administrador crea un canal
//! y manda un extremo al proveedor, que lo lee con `Apertura::leer`, y el otro al
//! cliente. No espera al proveedor: así un proveedor que a su vez le esté
//! pidiendo algo no se cruza con él. Por ese canal hablan los dos con el
//! protocolo de su bus (`controlador::remoto`). Uno ACPI llega con la manija del
//! núcleo, sin nadie en medio.
//!
//! # Soltar
//! Cada entrega lleva un `Testigo`. Lo guarda el proveedor junto al canal (en
//! ACPI, el cliente junto a la manija); al soltarlo, el aparato vuelve a estar
//! libre. Un proveedor lo suelta cuando el cliente cerró su canal y el aparato
//! ya se puede dar a otro. La excepción es un controlador de GPIO: lo toman
//! varios a la vez, porque lo que tiene un dueño es cada línea.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::acpi::{AparatoAcpi, InfoAparatoAcpi};
use nv::canal::{ManijaRecibida, Mensaje};
use nv::interfaz::{Instante, SIN_PADRE, TipoObjeto};
use nv::{Aparato, Canal, EntregaAcpi, Error, ParEventos};
use paquete_controladores::regla::{Bus, Identidad};

use crate::{LARGO_NOMBRE, LARGO_RUTA, Plano, Respuesta, bytes_de, fijar_texto, leer};

/// Bit de `EntradaAparato::direccion` de los que no son PCI.
pub const BIT_PUBLICADO: u32 = 1 << 31;
/// Bytes de la identidad de un aparato publicado como mucho.
pub const MAX_IDENTIDAD: usize = 8 * 1024;

/// Valores de `EntradaAparato::bus`. Hasta 8, los de `Bus`.
pub mod codigo_bus {
    pub const PCI: u8 = 1;
    pub const USB: u8 = 2;
    pub const ACPI: u8 = 3;
    pub const HDA: u8 = 4;
    pub const SDIO: u8 = 5;
    pub const VIRTIO: u8 = 6;
    pub const VMBUS: u8 = 7;
    pub const OTRO: u8 = 8;
    pub const I2C: u8 = 9;
    pub const SPI: u8 = 10;
    pub const SERIE: u8 = 11;
    pub const GPIO: u8 = 12;
    pub const BLUETOOTH: u8 = 13;
}

/// El bus del que cuelga un aparato publicado: dice con qué protocolo se le
/// habla. Con qué se lo elige lo dice su identidad: uno I²C que nombra el ACPI
/// tiene identidad ACPI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusAparato {
    Usb,
    Acpi,
    Hda,
    Sdio,
    Virtio,
    Vmbus,
    I2c,
    Spi,
    Serie,
    Gpio,
    Bluetooth,
    /// Otro, con su nombre: el de `Identidad::otro`, que es donde viaja.
    Otro(&'static str),
}

impl BusAparato {
    pub const fn codigo(self) -> u8 {
        match self {
            BusAparato::Usb => codigo_bus::USB,
            BusAparato::Acpi => codigo_bus::ACPI,
            BusAparato::Hda => codigo_bus::HDA,
            BusAparato::Sdio => codigo_bus::SDIO,
            BusAparato::Virtio => codigo_bus::VIRTIO,
            BusAparato::Vmbus => codigo_bus::VMBUS,
            BusAparato::I2c => codigo_bus::I2C,
            BusAparato::Spi => codigo_bus::SPI,
            BusAparato::Serie => codigo_bus::SERIE,
            BusAparato::Gpio => codigo_bus::GPIO,
            BusAparato::Bluetooth => codigo_bus::BLUETOOTH,
            BusAparato::Otro(_) => codigo_bus::OTRO,
        }
    }
}

/// Lo que se publica.
#[derive(Clone, Debug)]
pub struct AparatoPublicado {
    pub bus: BusAparato,
    /// Con qué lo elige el catálogo.
    pub identidad: Identidad,
    /// Su lugar, que no cambia entre arranques: la ruta de su padre y dónde
    /// cuelga de él (`usb:pci0000/01.3/2.1:1.0`). Única. La que mide más de
    /// `LARGO_RUTA` se acorta con `ruta_corta`.
    pub ruta: String,
    /// `EntradaAparato::direccion` del aparato del que cuelga, o `SIN_PADRE`.
    pub padre: u32,
    /// Cómo se llama su clase: `teclado`, `camara`. El administrador le pone un
    /// número, y el mismo mientras corra a lo que esté en la misma ruta.
    pub nombre: String,
}

impl AparatoPublicado {
    pub fn nuevo(bus: BusAparato, identidad: Identidad, ruta: &str, nombre: &str) -> AparatoPublicado {
        AparatoPublicado { bus, identidad, ruta: String::from(ruta), padre: SIN_PADRE, nombre: String::from(nombre) }
    }

    /// Lo que va detrás de la `Peticion` en `PUBLICAR`.
    pub(crate) fn cuerpo(&self) -> Result<Vec<u8>, Error> {
        if self.ruta.is_empty() || self.identidad.bus == Bus::Pci {
            return Err(Error::ArgumentoInvalido);
        }
        let identidad = self.identidad.a_bytes();
        if identidad.len() > MAX_IDENTIDAD {
            return Err(Error::FueraDeRango);
        }
        let mut c = CabeceraPublicar {
            padre: self.padre,
            bus: u32::from(self.bus.codigo()),
            largo_identidad: identidad.len() as u32,
            ..CabeceraPublicar::default()
        };
        fijar_texto(&mut c.nombre, &self.nombre);
        let mut bytes = bytes_de(&c).to_vec();
        bytes.extend_from_slice(&identidad);
        Ok(bytes)
    }
}

/// Va detrás de la `Peticion` en `PUBLICAR`; le siguen los bytes de la identidad.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CabeceraPublicar {
    pub padre: u32,
    /// `codigo_bus::*`.
    pub bus: u32,
    pub largo_identidad: u32,
    pub _relleno: u32,
    pub nombre: [u8; LARGO_NOMBRE],
}

/// Lo que recibe el proveedor por cada cliente, con dos manijas: el canal y el
/// testigo.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MensajeApertura {
    /// `ABRIR`.
    pub operacion: u32,
    pub id: u32,
}

/// `MensajeApertura::operacion`.
pub const ABRIR: u32 = 1;

// SEGURIDAD: las dos son `repr(C)` y solo tienen enteros, sin huecos.
unsafe impl Plano for CabeceraPublicar {}
unsafe impl Plano for MensajeApertura {}

const _: () = {
    assert!(size_of::<CabeceraPublicar>() == 32);
    assert!(size_of::<MensajeApertura>() == 8);
    // Sin huecos: viaja tal cual (`bytes_info`).
    assert!(size_of::<InfoAparatoAcpi>() == 16 + 16 + 256 + 16 + 128 + 64);
};

/// Mientras exista, el aparato está entregado.
#[derive(Debug)]
pub struct Testigo(#[allow(dead_code)] ParEventos);

fn sacar(manijas: &mut Vec<ManijaRecibida>, tipo: TipoObjeto) -> Result<nv::Manija, Error> {
    let i = manijas.iter().position(|m| m.tipo == Some(tipo)).ok_or(Error::TipoIncorrecto)?;
    Ok(manijas.swap_remove(i).manija)
}

/// Un cliente que quiere el aparato que se publicó con `id`.
#[derive(Debug)]
pub struct Apertura {
    pub id: u32,
    /// El extremo del proveedor. Cerrarlo es negarle el aparato o quitárselo.
    pub canal: Canal,
    /// Se suelta cuando el aparato vuelve a estar libre.
    pub testigo: Testigo,
}

impl Apertura {
    fn de(mut m: Mensaje) -> Result<Apertura, Error> {
        let c = leer::<MensajeApertura>(&m.datos)?;
        if c.operacion != ABRIR {
            return Err(Error::NoSoportado);
        }
        let canal = Canal::desde_manija(sacar(&mut m.manijas, TipoObjeto::Canal)?);
        let testigo = Testigo(ParEventos::desde_manija(sacar(&mut m.manijas, TipoObjeto::ParEventos)?));
        Ok(Apertura { id: c.id, canal, testigo })
    }

    /// Lee una del extremo propio del canal del proveedor, sin esperar
    /// (`DebeEsperar` si no hay).
    pub fn leer(proveedor: &Canal) -> Result<Apertura, Error> {
        Apertura::de(proveedor.leer()?)
    }

    pub fn esperar(proveedor: &Canal, plazo: Instante) -> Result<Apertura, Error> {
        Apertura::de(proveedor.esperar_mensaje(plazo)?)
    }
}

/// Un aparato tomado.
pub enum Obtenido {
    Pci(Aparato),
    /// Con la manija del núcleo. El testigo se suelta después de ella.
    Acpi(AparatoAcpi, Testigo),
    /// Un canal con quien maneja su bus.
    Remoto(Canal),
}

impl Obtenido {
    pub(crate) fn leer(mut m: Mensaje) -> Result<Obtenido, Error> {
        match m.manijas.first().and_then(|p| p.tipo) {
            Some(TipoObjeto::Aparato) => Ok(Obtenido::Pci(Aparato::desde_manija(sacar(&mut m.manijas, TipoObjeto::Aparato)?))),
            Some(TipoObjeto::Canal) => Ok(Obtenido::Remoto(Canal::desde_manija(sacar(&mut m.manijas, TipoObjeto::Canal)?))),
            Some(TipoObjeto::AparatoAcpi) => {
                let info = leer_info(m.datos.get(size_of::<Respuesta>()..).unwrap_or_default())?;
                let entrega = EntregaAcpi::desde_manija(sacar(&mut m.manijas, TipoObjeto::AparatoAcpi)?);
                let testigo = Testigo(ParEventos::desde_manija(sacar(&mut m.manijas, TipoObjeto::ParEventos)?));
                Ok(Obtenido::Acpi(AparatoAcpi::desde(entrega, info), testigo))
            }
            _ => Err(Error::TipoIncorrecto),
        }
    }
}

/// El aparato de una respuesta a `ACOMPANANTE`.
pub(crate) fn leer_acpi(mut m: Mensaje) -> Result<AparatoAcpi, Error> {
    let info = leer_info(m.datos.get(size_of::<Respuesta>()..).unwrap_or_default())?;
    Ok(AparatoAcpi::desde(EntregaAcpi::desde_manija(sacar(&mut m.manijas, TipoObjeto::AparatoAcpi)?), info))
}

/// Los bytes de la descripción de un aparato ACPI.
pub fn bytes_info(info: &InfoAparatoAcpi) -> &[u8] {
    // SEGURIDAD: es `repr(C)`, solo enteros y arreglos de bytes, y sin huecos
    // (comprobado arriba); se leen sus bytes, vivos mientras viva `info`.
    unsafe { core::slice::from_raw_parts((info as *const InfoAparatoAcpi).cast::<u8>(), size_of::<InfoAparatoAcpi>()) }
}

pub fn leer_info(bytes: &[u8]) -> Result<InfoAparatoAcpi, Error> {
    if bytes.len() < size_of::<InfoAparatoAcpi>() {
        return Err(Error::FormatoInvalido);
    }
    // SEGURIDAD: hay bytes de sobra, cualquier contenido es válido y la lectura
    // no exige alineación.
    Ok(unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<InfoAparatoAcpi>()) })
}

/// La ruta, si cabe en `LARGO_RUTA`; si no, su comienzo y un resumen de toda
/// ella, que la distingue de otra con el mismo comienzo.
pub fn ruta_corta(ruta: &str) -> String {
    if ruta.len() <= LARGO_RUTA {
        return String::from(ruta);
    }
    // FNV-1a de 64 bits.
    let resumen = ruta.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    let mut corte = LARGO_RUTA - 17;
    while !ruta.is_char_boundary(corte) {
        corte -= 1;
    }
    format!("{}~{:016x}", &ruta[..corte], resumen)
}
