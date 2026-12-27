//! Lo común de las controladoras SAS y RAID de Broadcom/LSI (Fusion-MPT 1,
//! MPI 2.x, MPI3 y MegaRAID). Todas entregan a sus discos órdenes SCSI: cambia
//! cómo viajan, no lo que se hace con ellas.
//!
//! - `Adaptador`: lo que pone cada generación (mandar, recoger, administrar
//!   tareas, listar destinos, reiniciar).
//! - `hba::Hba`: el `ControladorAlmacenamiento` entero sobre un `Adaptador`.
//! - `memoria`: tramos partidos y lectura de respuestas del aparato.
//! - `mpi`: listas de tramos y respuestas SCSI con el formato MPI.
//! - `timbre`: el saludo por el registro de timbre, común a todas las MPT.

#![no_std]

extern crate alloc;

pub mod hba;
pub mod memoria;
pub mod mpi;
pub mod timbre;

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::almacenamiento::{Aviso, FalloOrden, Lugar, Reanudacion, Sentido, Transporte};
use controlador::Fallo;
use controlador::pci::{Dma, Tramo};
pub use scsi::Resultado;

pub use hba::Hba;

/// El fabricante PCI de LSI, que Broadcom conserva.
pub const FABRICANTE: u16 = 0x1000;

/// Lo que se le da al firmware para contestar una orden de administración.
pub const PLAZO_GESTION_US: u64 = 30_000_000;

/// Qué es un destino, para saber qué se le puede pedir.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Clase {
    /// Un disco, cinta u óptica SAS o SATA.
    #[default]
    Fisico,
    /// Un volumen que arma la controladora.
    Volumen,
    /// Un NVMe detrás de una controladora de tres modos.
    Nvme,
}

/// Algo a lo que se le pueden mandar órdenes SCSI.
#[derive(Clone, Debug, Default)]
pub struct Destino {
    /// Identidad que sobrevive a un reinicio (dirección SAS, WWID del volumen,
    /// número de disco): con ella se reconoce aunque cambie su `asa`.
    pub clave: u64,
    /// Con qué lo nombra el firmware ahora (DevHandle, número de destino).
    pub asa: u32,
    pub clase: Clase,
    pub transporte: Transporte,
    pub lugar: Lugar,
    /// Puede tener más de un LUN: se le pregunta REPORT LUNS.
    pub varios_lun: bool,
    /// Bits de `estado` que sabe la controladora (volumen degradado o caído).
    pub estado: u32,
    /// Mbit/s del enlace; 0 si no se sabe.
    pub velocidad: u32,
    /// Identificador mundial, si la controladora lo da.
    pub identificador: Vec<u8>,
    pub notas: Vec<String>,
}

/// Hasta dónde llega una orden.
#[derive(Clone, Copy, Debug)]
pub struct Alcance {
    pub bytes: u32,
    pub tramos: u32,
    pub bytes_tramo: u32,
    /// Órdenes a la vez en una unidad.
    pub por_unidad: u32,
}

/// Una orden SCSI para mandar.
pub struct Peticion<'a> {
    pub asa: u32,
    pub clase: Clase,
    pub lun: u64,
    pub cdb: &'a [u8],
    pub tramos: &'a [Tramo],
    /// Bytes que suman los tramos.
    pub largo: u32,
    pub sentido: Sentido,
}

/// Una orden que el adaptador da por terminada: el aparato ya no toca su memoria.
pub struct Fin {
    pub ficha: u16,
    /// `Err`: no llegó a contestar (se fue, falló el transporte, se abortó).
    pub resultado: Result<Resultado, FalloOrden>,
}

/// Administración de tareas SCSI.
#[derive(Clone, Copy, Debug)]
pub enum Gestion {
    AbortarOrden { ficha: u16, asa: u32, lun: u64 },
    ReiniciarUnidad { asa: u32, lun: u64 },
    ReiniciarDestino { asa: u32 },
}

/// Lo que pone cada generación de controladoras. Lo usa un solo hilo.
///
/// Una `ficha` va de 0 a `fichas() - 1`; `Hba` no repite una hasta que sale en
/// un `Fin` o hasta que un `reiniciar` o un `detener` las da todas por perdidas.
/// Las tres funciones que reinician o detienen, si fallan, dejan el bus maestro
/// apagado: la memoria de las órdenes se puede soltar.
pub trait Adaptador: Send {
    fn dma(&self) -> Dma;
    fn fichas(&self) -> u16;
    fn alcance(&self, clase: Clase) -> Alcance;
    fn aviso(&self) -> Aviso;

    fn enviar(&mut self, ficha: u16, peticion: &Peticion) -> Result<(), FalloOrden>;
    /// Terminó una tanda de `enviar`.
    fn empujar(&mut self) {}
    /// Recoge lo terminado, atiende los sucesos y vuelve a habilitar su aviso.
    fn recoger(&mut self, fines: &mut Vec<Fin>);
    /// Espera la respuesta del firmware, con su plazo. Las órdenes que caigan
    /// por ella salen en `recoger`.
    fn gestionar(&mut self, gestion: Gestion) -> Result<(), Fallo>;

    /// Lo que hay ahora, preguntándole al firmware.
    fn destinos(&mut self) -> Result<Vec<Destino>, Fallo>;
    /// El destino ya no está y no le queda nada en curso.
    fn olvidar(&mut self, _asa: u32) {}
    /// `true` una vez tras un suceso que pide volver a mirar los destinos.
    fn cambiaron(&mut self) -> bool;

    /// Comprueba que el firmware sigue en marcha; el fallo trae su código.
    fn sano(&mut self) -> Result<(), Fallo>;
    /// Reinicia la controladora y la deja otra vez lista.
    fn reiniciar(&mut self) -> Result<(), Fallo>;
    /// Deja la controladora sin DMA ni interrupciones, para dormir.
    fn detener(&mut self) -> Vec<String>;
    fn reanudar(&mut self) -> Result<Reanudacion, Fallo>;

    fn describir(&self) -> String;
    fn diario(&self) -> Vec<String>;
    fn anotar(&mut self, linea: String);
    fn ausente(&self) -> bool;
}
