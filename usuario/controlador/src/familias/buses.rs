//! Controladores que ofrecen un bus a otros: I²C, SMBus, SPI, GPIO, I3C, SDIO,
//! puertos serie y transportes de virtio y de VMBus. Los usa el servicio `buses`,
//! que publica en el administrador lo que cuelga de cada uno. Lo que ofrecen
//! implementa los traits de `crate::buses`.
//!
//! Los anfitriones USB no van aquí: su familia es `usb`.
//!
//! Un bus se comparte (`Arc`) y lo llaman varios hilos a la vez: cada operación
//! con espera se hace en el hilo que la pide, que puede esperar la interrupción
//! con `Interrupcion::esperar_disparo` y un plazo. `atender` queda para lo que
//! llega solo (cambios de una línea, un aparato que se enchufa).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;

use crate::buses::acpi::AparatoAcpi;
use crate::buses::anfitrion::CanalAnfitrion;
use crate::buses::gpio::Gpio;
use crate::buses::i2c::BusI2c;
use crate::buses::sdio::AparatoSdio;
use crate::buses::serie::PuertoSerie;
use crate::buses::spi::BusSpi;
use crate::buses::virtio::AparatoVirtio;
use crate::buses::vmbus::CanalVmbus;
use crate::buses::xen::AparatoXen;
use crate::fallo::Fallo;
use crate::familias::Comun;
use crate::modulo::Familia;

/// La familia, para `modulo!`.
pub struct Buses;

impl Familia for Buses {
    const NOMBRE: &'static str = "buses";
    type Controlador = Box<dyn ControladorBuses>;
}

/// Un bus o un aparato que un controlador ofrece.
pub enum Ofrecido {
    I2c(Arc<dyn BusI2c>),
    Spi(Arc<dyn BusSpi>),
    Gpio(Arc<dyn Gpio>),
    Serie(Box<dyn PuertoSerie>),
    Sdio(Box<dyn AparatoSdio>),
    Virtio(Box<dyn AparatoVirtio>),
    Vmbus(Box<dyn CanalVmbus>),
    /// Un aparato paravirtual de Xen (`Identidad::otro("xen", [tipo])`).
    Xen(Box<dyn AparatoXen>),
    /// Un servicio de la máquina anfitriona (`Identidad::otro("anfitrion", [tipo])`).
    Anfitrion(Box<dyn CanalAnfitrion>),
}

/// Algo que apareció o se fue de un controlador.
pub enum CambioBus {
    /// `lugar` es único y estable dentro del controlador (`"0"`, `"canal-3"`).
    Nuevo { lugar: String, que: Ofrecido },
    Retirado { lugar: String },
}

pub trait ControladorBuses: Comun {
    /// Lo que ofrece al arrancar, con su lugar. Se pide una sola vez.
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)>;
    /// Llegó el aviso `numero` de este controlador.
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<CambioBus>;
    /// El aparato del ACPI del que es este controlador, si tiene uno: con su
    /// ruta se resuelven los `_CRS` de lo que cuelga de él.
    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        None
    }
    /// Pone en marcha lo que se haya quitado tras un fallo que detuvo el bus.
    fn recuperar(&mut self) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("recuperar el controlador del bus"))
    }
}
