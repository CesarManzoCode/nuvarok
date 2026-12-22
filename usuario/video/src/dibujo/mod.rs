//! Dibujo de triángulos con sombreadores y trabajos de clientes en su propio
//! espacio de la gráfica. Declaración: `docs/declaraciones/video-dibujo.md`.
//!
//! - `cuadro`: qué se dibuja, y su traducción a paquetes.
//! - `estado`: el estado completo de la tubería.
//! - `sombreadores`: los incluidos y la descripción de los propios.
//! - `revisor`: qué órdenes se aceptan de un cliente.
//! - `trabajos`: espacios de clientes, cola, fallos y cuelgues (`Dibujo`).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::gpu::Gpu;
use crate::interfaz::{Anillo, Bufer, EspacioGpu, Falla, Motor, R};

pub mod cuadro;
mod estado;
pub mod pm4;
mod pruebas;
pub mod recursos;
pub mod registros;
pub mod revisor;
pub mod sombreadores;
mod trabajos;

pub use cuadro::{
    AnchoIndice, Comparacion, Cuadro, Descarte, Llamada, Mezcla, Profundidad, Propios, Rectangulo, Recurso, Sombreado, ValorRecurso, Ventana, Vertice,
};
pub use pruebas::probar;
pub use recursos::{Borde, Filtro, Textura, Zona};
pub use sombreadores::Programa;
pub use trabajos::{Dibujo, Estado, FIN_CLIENTE, INICIO_CLIENTE, PALABRAS_MAXIMAS};

/// Lo que el dibujo pide al motor de la gráfica (`gpu::Gpu`).
pub trait Grafica {
    fn anillo(&self, motor: Motor) -> Option<&dyn Anillo>;
    fn espacio_nuevo(&self) -> R<Box<dyn EspacioGpu>>;
    /// Entrega y olvida los fallos de memoria de `vmid`, completos (dirección,
    /// unidad, permiso). Incluye los que el aparato ya registró aunque su
    /// interrupción no se haya atendido.
    fn fallos_de(&self, vmid: u32) -> Vec<String>;
    /// Recupera un motor colgado y dice qué hizo. Lo que tenía pendiente, él y
    /// los motores que cayeron con él, queda perdido: sus vallas cuentan como
    /// terminadas y `Anillo::esperar` da error con ellas.
    fn recuperar(&self, motor: Motor) -> R<String>;
}

impl Grafica for Gpu {
    fn anillo(&self, motor: Motor) -> Option<&dyn Anillo> {
        Gpu::anillo(self, motor)
    }

    fn espacio_nuevo(&self) -> R<Box<dyn EspacioGpu>> {
        Gpu::espacio_nuevo(self)
    }

    fn fallos_de(&self, vmid: u32) -> Vec<String> {
        self.tomar_fallos(vmid).iter().map(|f| f.texto()).collect()
    }

    fn recuperar(&self, motor: Motor) -> R<String> {
        Gpu::recuperar(self, motor)
    }
}

/// Copia palabras a un búfer que ve la gráfica.
pub(crate) fn escribir(b: &dyn Bufer, byte: usize, palabras: &[u32]) -> R<()> {
    comprobar_tramo(b, byte, palabras.len())?;
    for (n, p) in palabras.iter().enumerate() {
        // SAFETY: el tramo cabe en el búfer y está alineado a 4.
        unsafe { b.puntero().add(byte + n * 4).cast::<u32>().write_volatile(*p) };
    }
    Ok(())
}

/// Lee una palabra de un búfer que ve la gráfica.
pub(crate) fn leer(b: &dyn Bufer, byte: usize) -> R<u32> {
    comprobar_tramo(b, byte, 1)?;
    // SAFETY: la palabra cabe en el búfer y está alineada a 4.
    Ok(unsafe { b.puntero().add(byte).cast::<u32>().read_volatile() })
}

fn comprobar_tramo(b: &dyn Bufer, byte: usize, palabras: usize) -> R<()> {
    let fin = palabras.checked_mul(4).and_then(|l| l.checked_add(byte));
    if byte % 4 != 0 || fin.is_none_or(|f| f > b.largo()) {
        return Err(Falla::nueva(format!("dibujo: {} palabras desde el byte {} no caben en un búfer de {}", palabras, byte, b.largo())));
    }
    Ok(())
}
