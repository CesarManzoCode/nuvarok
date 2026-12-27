//! Un aparato virtio, venga de PCI o de memoria (Virtual I/O Device 1.x).
//!
//! El transporte lo pone quien entrega el aparato; el módulo negocia, arma sus
//! colas en memoria DMA y las activa.

use crate::avisos::Avisos;
use crate::fallo::Fallo;
use crate::pci::Dma;

/// Dónde está cada parte de una cola, en direcciones de bus.
#[derive(Clone, Copy, Debug)]
pub struct ColaVirtio {
    pub cantidad: u16,
    pub descriptores: u64,
    pub disponibles: u64,
    pub usados: u64,
}

pub trait AparatoVirtio: Send {
    fn tipo(&self) -> u32;
    fn dma(&self) -> Result<Dma, Fallo>;
    /// Reinicia el aparato y espera a que lo confirme.
    fn reiniciar(&self) -> Result<(), Fallo>;
    /// Las características que ofrece.
    fn ofrece(&self) -> u64;
    /// Acepta estas (con `VIRTIO_F_VERSION_1` siempre) y pasa por `FEATURES_OK`.
    fn aceptar(&self, caracteristicas: u64) -> Result<(), Fallo>;
    fn colas(&self) -> u16;
    /// Lo más larga que puede ser una cola; 0 si no existe.
    fn largo_maximo(&self, cola: u16) -> Result<u16, Fallo>;
    /// Activa una cola; sus avisos llegan como el aviso `aviso`. Si el transporte
    /// no tiene una interrupción para cada una, las que la comparten avisan con
    /// el número de la primera: ante cualquier aviso se revisan todas.
    fn activar_cola(&self, cola: u16, donde: ColaVirtio, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
    /// Detiene una cola sin reiniciar el aparato, para volver a armarla
    /// (`VIRTIO_F_RING_RESET`, que tiene que estar aceptada).
    fn reiniciar_cola(&self, _cola: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("reiniciar una sola cola virtio"))
    }
    /// Vuelve a habilitar los avisos de una cola ya atendida.
    fn confirmar(&self, cola: u16) -> Result<(), Fallo>;
    /// Le dice al aparato que hay algo nuevo en una cola.
    fn avisar(&self, cola: u16);
    /// El aparato queda en marcha (`DRIVER_OK`).
    fn listo(&self) -> Result<(), Fallo>;
    /// Lee su configuración propia, entera y sin mezclar dos versiones.
    fn leer_config(&self, d: usize, destino: &mut [u8]) -> Result<(), Fallo>;
    fn escribir_config(&self, d: usize, datos: &[u8]) -> Result<(), Fallo>;
    /// Los cambios de la configuración llegan como el aviso `aviso`.
    fn avisar_config(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
    /// `true` si el aparato pidió que lo reinicien (`DEVICE_NEEDS_RESET`).
    fn necesita_reinicio(&self) -> bool;
}
