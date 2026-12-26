//! Las líneas con que el ACPI deja encender y despertar un chip colgado de un
//! puerto serie. Cada fabricante sabe qué hace la primera, la segunda…; aquí
//! solo se encuentran.

use alloc::boxed::Box;

use controlador::buses::acpi::Recurso;
use controlador::buses::gpio::LineaGpio;
use controlador::buses::serie::PuertoSerie;

/// La línea del `cual`-ésimo recurso GPIO de entrada y salida (`GpioIo`) del
/// aparato del puerto, contando desde 0 y sin las de interrupción.
pub fn linea(puerto: &dyn PuertoSerie, cual: usize) -> Option<Box<dyn LineaGpio>> {
    let acpi = puerto.acpi()?;
    let recursos = acpi.recursos().ok()?;
    let (posicion, _) = recursos.iter().enumerate().filter(|(_, r)| matches!(r, Recurso::Gpio { .. })).nth(cual)?;
    // `gpio` cuenta el recurso entre todos los de `_CRS`.
    acpi.gpio(posicion, 0).ok()
}
