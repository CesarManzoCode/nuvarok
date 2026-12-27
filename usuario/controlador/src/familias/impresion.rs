//! Controladores de impresoras y escáneres conectados al equipo: el camino de bytes
//! hasta el aparato y el estado de su puerto. Los aloja el servicio `impresion`, que
//! es quien sabe los lenguajes (PCL, PostScript, raster…) y los protocolos (IPP, eSCL).
//!
//! Un controlador es **un canal**: una interfaz de clase impresora, o una de las
//! interfaces IPP sobre USB de un aparato (cada una lleva sus propias conexiones
//! HTTP; el servicio junta las del mismo aparato por `Informacion::aparato`).
//!
//! Nada espera: `enviar` encola y la transferencia queda pendiente el tiempo que
//! haga falta (una impresora sin papel no toma más datos durante minutos), y lo que
//! llega se recoge con `recibir`. El controlador avisa por sus avisos y el servicio
//! lo pasa a `atender`.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;

use crate::fallo::Fallo;
use crate::familias::Comun;
use crate::modulo::Familia;

/// La familia, para `modulo!`.
pub struct Impresion;

impl Familia for Impresion {
    const NOMBRE: &'static str = "impresion";
    type Controlador = Box<dyn ControladorImpresion>;
}

/// Qué viaja por el canal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClaseCanal {
    /// El lenguaje de la impresora tal cual; lo que conteste vuelve por `recibir`.
    #[default]
    Impresora,
    /// HTTP/1.1 (IPP y eSCL sobre USB): cada pedido va entero y su respuesta vuelve.
    Http,
}

/// Lo que el aparato dice de sí mismo. Todo viene de él: no se confía en su forma.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Informacion {
    pub clase: ClaseCanal,
    /// Igual para todos los canales del mismo aparato físico y distinto entre aparatos.
    pub aparato: String,
    pub fabricante: String,
    pub modelo: String,
    pub serie: String,
    /// La identificación IEEE 1284 entera (`MFG:…;MDL:…;CMD:…;`); vacía si no la da.
    pub identificacion: String,
    /// Los lenguajes del campo `COMMAND SET` de esa identificación, tal como vienen.
    pub lenguajes: Vec<String>,
    /// Si puede contestar (hay camino del aparato al equipo).
    pub bidireccional: bool,
    pub vid: u16,
    pub pid: u16,
}

/// Las líneas de estado del puerto de una impresora (clase impresora de USB).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EstadoPuerto {
    pub sin_papel: bool,
    pub seleccionada: bool,
    pub error: bool,
    /// El byte tal cual.
    pub crudo: u8,
}

pub trait ControladorImpresion: Comun {
    fn informacion(&self) -> Informacion;

    /// Las líneas de estado. Espera a lo sumo lo que dura un pedido de control.
    fn estado_puerto(&mut self) -> Result<EstadoPuerto, Fallo> {
        Err(Fallo::no_soportado("leer las líneas de estado del puerto"))
    }

    /// Cuántos bytes toma ahora `enviar`; 0 mientras lo encolado esté lleno.
    fn cabe(&self) -> usize;

    /// Encola hacia el aparato y devuelve cuántos tomó (a lo sumo `cabe`).
    fn enviar(&mut self, datos: &[u8]) -> Result<usize, Fallo>;

    /// Bytes encolados que el aparato todavía no aceptó.
    fn pendiente(&self) -> usize;

    /// Lo que ya llegó del aparato; 0 si no hay nada.
    fn recibir(&mut self, destino: &mut [u8]) -> Result<usize, Fallo>;

    /// Llegó el aviso `numero` de este controlador. Un fallo de una transferencia
    /// (que no sea la de un aparato retirado) sale por aquí.
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Result<(), Fallo>;

    /// Cancela lo encolado y lo recibido y deja el canal como recién abierto.
    fn reiniciar(&mut self) -> Result<(), Fallo>;
}
