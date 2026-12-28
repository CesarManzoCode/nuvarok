//! Discos y ópticas ATA tras un controlador que va de a una orden.
//!
//! - `Chip`: lo que pone cada controlador (mandar una orden a un puerto).
//! - `servidor`: el `ControladorAlmacenamiento` común sobre un `Chip`.
//! - `reparto`: varios `Servidor` del mismo aparato, cada uno en su hilo.
//! - `obrero`: ese hilo, y cómo se corta lo que está esperando.
//! - `sff`: el canal de registros heredado (con o sin DMA de bus maestro).
//!
//! Los datos llegan en `Datos::Bytes`: cada `Chip` usa su propia memoria de DMA.

#![no_std]

extern crate alloc;

pub mod obrero;
pub mod reparto;
pub mod sata;
pub mod servidor;
pub mod sff;
mod unidad;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::almacenamiento::{
    ClaseFallo, FalloOrden, Lugar, RegistrosAta, RespuestaCruda, Sentido, Transporte,
};

pub use obrero::Corte;
pub use reparto::Reparto;
pub use servidor::Servidor;

/// Bytes de datos de una orden, como mucho.
pub const MAX_TRANSFERENCIA: usize = 128 * 1024;

/// Bits del registro de estado.
pub mod estado {
    pub const BSY: u8 = 0x80;
    pub const DRDY: u8 = 0x40;
    pub const DF: u8 = 0x20;
    pub const DRQ: u8 = 0x08;
    pub const ERR: u8 = 0x01;
}

/// Bits del registro de error.
pub mod error {
    pub const ICRC: u8 = 0x80;
    pub const UNC: u8 = 0x40;
    pub const IDNF: u8 = 0x10;
    pub const ABRT: u8 = 0x04;
}

/// Qué hay en un puerto.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Clase {
    #[default]
    Nada,
    Ata,
    Atapi,
}

impl Clase {
    /// Por la firma que deja un aparato tras reiniciarse (cuenta y LBA).
    pub fn de_firma(cuenta: u8, lba: u32) -> Clase {
        match (cuenta, lba & 0xff_ffff) {
            (_, 0xeb_14_01) | (_, 0xeb_14_00) => Clase::Atapi,
            (1, 0x00_00_01) => Clase::Ata,
            _ => Clase::Nada,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocolo {
    SinDatos,
    PioLeer,
    PioEscribir,
    DmaLeer,
    DmaEscribir,
}

impl Protocolo {
    pub fn escribe(self) -> bool {
        matches!(self, Protocolo::PioEscribir | Protocolo::DmaEscribir)
    }

    pub fn dma(self) -> bool {
        matches!(self, Protocolo::DmaLeer | Protocolo::DmaEscribir)
    }
}

/// Una orden ATA lista para un puerto.
#[derive(Clone, Copy, Debug)]
pub struct Tarea {
    pub r: RegistrosAta,
    pub extendida: bool,
    pub protocolo: Protocolo,
    pub plazo_ms: u32,
}

/// Cómo acabó una orden de paquete.
#[derive(Clone, Copy, Debug, Default)]
pub struct Final {
    /// Registro de estado y de error.
    pub estado: u8,
    pub error: u8,
    pub movidos: usize,
}

/// Lo que pone cada controlador. Los puertos van de 0 a `puertos() - 1`.
pub trait Chip: Send {
    fn puertos(&self) -> usize;
    fn lugar(&self, puerto: usize) -> Lugar {
        Lugar { puerto: puerto as u32, ..Lugar::default() }
    }
    fn transporte(&self, _puerto: usize) -> Transporte {
        Transporte::Sata
    }
    /// Reinicia el enlace y el aparato del puerto y dice qué hay.
    fn detectar(&mut self, puerto: usize) -> Result<Clase, Fallo>;
    /// Ejecuta una orden entera. `Ok` trae los registros del final (`orden` =
    /// estado, `caracteristicas` = error); con ERR o DF es `Err`.
    fn orden(&mut self, puerto: usize, tarea: &Tarea, datos: &mut [u8]) -> Result<RegistrosAta, FalloOrden>;
    /// PACKET de ATAPI con su CDB.
    fn paquete(&mut self, _puerto: usize, _cdb: &[u8], _sentido: Sentido, _datos: &mut [u8], _dma: bool, _plazo_ms: u32) -> Result<Final, FalloOrden> {
        Err(FalloOrden::no_soportado("órdenes de paquete (ATAPI) en este controlador"))
    }
    /// Con qué se corta una orden de paquete desde otro hilo, si el chip sabe.
    fn corte(&self) -> Option<Corte> {
        None
    }
    /// Programa el modo de transferencia del puerto según el IDENTIFY.
    fn preparar(&mut self, _puerto: usize, _identificacion: &[u8], _clase: Clase) -> Vec<String> {
        Vec::new()
    }
    /// Tras errores de enlace repetidos: baja de velocidad o deja el DMA.
    fn bajar(&mut self, _puerto: usize) -> Option<String> {
        None
    }
    /// Si las órdenes de datos del puerto van por DMA.
    fn usa_dma(&self, puerto: usize) -> bool;
    fn maximo_sectores(&self, _puerto: usize) -> u32 {
        256
    }
    /// Si el chip no deja pasar TRIM.
    fn sin_trim(&self, _puerto: usize) -> bool {
        false
    }
    /// Puertos en los que se enchufó o desenchufó algo desde la última vez.
    fn cambios(&mut self) -> Vec<usize> {
        Vec::new()
    }
    fn enchufable(&self, _puerto: usize) -> bool {
        false
    }
    /// Mbit/s del enlace; 0 si no se sabe.
    fn velocidad(&self, _puerto: usize) -> u32 {
        0
    }
    fn ausente(&self) -> bool {
        false
    }
    fn describir(&self) -> String;
    /// Deja de hacer DMA antes de dormir.
    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// Vuelve a programar el chip. `true` si había perdido la configuración.
    fn reanudar(&mut self) -> Result<bool, Fallo>;
}

/// El fallo de una orden que acabó con ERR o DF, con sus registros.
pub fn fallo_ata(que: &str, regs: RegistrosAta) -> FalloOrden {
    let error = regs.caracteristicas as u8;
    let estado_ = regs.orden;
    let clase = if error & error::ICRC != 0 {
        ClaseFallo::Enlace
    } else if error & error::UNC != 0 {
        ClaseFallo::Medio
    } else if error & error::IDNF != 0 {
        ClaseFallo::FueraDeRango
    } else {
        ClaseFallo::Aparato
    };
    let lba = (clase == ClaseFallo::Medio).then_some(regs.lba);
    FalloOrden::nuevo(clase, format!("{}: estado {:#04x}, error {:#04x}, LBA {:#x}", que, estado_, error, regs.lba))
        .en_lba(lba)
        .con_respuesta(RespuestaCruda::Ata(regs))
}

/// Las dos direcciones de bus de 32 bits: para chips sin 64.
pub fn bajo32(bus: u64) -> Result<u32, Fallo> {
    u32::try_from(bus).map_err(|_| Fallo::protocolo(format!("la memoria DMA quedó en {:#x}, fuera de 32 bits", bus)))
}
