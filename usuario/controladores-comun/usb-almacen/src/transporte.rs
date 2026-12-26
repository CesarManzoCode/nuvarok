//! Lo que un protocolo tiene que saber hacer para llevar órdenes SCSI por USB.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::AparatoUsb;
use controlador::familias::almacenamiento::{FalloOrden, Sentido as Direccion};
use controlador::{Causa, Fallo};
use scsi::{Resultado, Traslado};

/// Una orden lanzada que acabó. `datos` es el búfer que trajo, lleno si leía.
pub struct Hecha {
    pub ficha: u64,
    pub resultado: Result<Resultado, FalloOrden>,
    pub datos: Vec<u8>,
}

pub trait Transporte: Send {
    fn nombre(&self) -> &'static str;
    fn aparato(&self) -> &dyn AparatoUsb;
    /// Las unidades solo entienden las formas de 10 bytes (ATAPI, UFI).
    fn modo10(&self) -> bool {
        false
    }
    /// Los números de unidad lógica que dice tener.
    fn unidades(&mut self) -> Vec<u8>;
    /// Manda una orden y la espera. Un `Err` es que no llegó a contestar.
    fn ejecutar(&mut self, lun: u8, cdb: &[u8], datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden>;
    /// Órdenes que puede tener en vuelo; 1: `Almacen` usa solo `ejecutar`.
    fn profundidad(&self) -> u32 {
        1
    }
    /// Manda una orden sin esperarla; devuelve los datos si no hay lugar.
    fn lanzar(&mut self, _ficha: u64, _lun: u8, _cdb: &[u8], datos: Vec<u8>, _sentido: Direccion, _plazo_ms: u32) -> Result<(), Vec<u8>> {
        Err(datos)
    }
    /// Recoge lo que haya terminado y vigila plazos.
    fn progresar(&mut self) {}
    fn hechas(&mut self) -> Vec<Hecha> {
        Vec::new()
    }
    /// Saca una orden en vuelo; igual aparece en `hechas`.
    fn cancelar(&mut self, _ficha: u64) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cancelar una orden en este transporte"))
    }
    /// Devuelve a un estado conocido la unidad y, si hace falta, el aparato.
    fn reiniciar(&mut self, lun: u8) -> Result<(), Fallo>;
    /// Cancela lo que quede en vuelo antes de dormir.
    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }
    fn reanudar(&mut self) -> Result<Vec<String>, Fallo>;
    fn describir(&self) -> String;
    /// Lo que haya pasado desde la última vez, para el diario.
    fn notas(&mut self) -> Vec<String> {
        Vec::new()
    }
}

/// El fallo de USB como fallo de una orden.
pub fn fallo_usb(que: &str, f: Fallo) -> FalloOrden {
    let causa = f.causa;
    let mut o = FalloOrden::from(f.en(que));
    // Lo que se perdió en el bus se puede repetir.
    if matches!(causa, Causa::Rechazado | Causa::Protocolo) {
        o.clase = controlador::familias::almacenamiento::ClaseFallo::Enlace;
    }
    o
}

/// El número de unidad lógica en sus 8 bytes (SAM), de un nivel.
pub fn lun_de_8(lun: u8) -> [u8; 8] {
    [0, lun, 0, 0, 0, 0, 0, 0]
}
