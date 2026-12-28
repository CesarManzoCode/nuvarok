//! Un canal del VMBus de Hyper-V.

use alloc::boxed::Box;
use alloc::vec::Vec;

use biblioteca::Memoria;

use crate::avisos::Avisos;
use crate::fallo::Fallo;
use crate::pci::Dma;

/// Un paquete recibido.
#[derive(Clone, Debug)]
pub struct PaqueteVmbus {
    pub tipo: u16,
    /// Con la que se contesta (`completar`), si el otro lado lo pide.
    pub transaccion: u64,
    pub pide_respuesta: bool,
    pub datos: Vec<u8>,
    /// En los de páginas de transferencia: el conjunto y sus rangos
    /// (desplazamiento, largo).
    pub conjunto: u16,
    pub rangos: Vec<(u32, u32)>,
}

/// Un rango de memoria que va con un paquete: páginas del huésped.
#[derive(Clone, Debug)]
pub struct RangoVmbus {
    pub desplazamiento: u32,
    pub largo: u32,
    pub paginas: Vec<u64>,
}

/// Direcciones físicas del huésped, sin RAM detrás, de las que el anfitrión
/// reserva para los aparatos del VMBus (el `_CRS`): donde un aparato pide que
/// se le ponga memoria (la de video).
pub struct TramoMmio {
    pub memoria: Memoria,
    /// Dirección física del primer byte.
    pub fisica: u64,
    pub largo: usize,
}

pub trait CanalVmbus: Send {
    /// GUID del tipo de aparato y de esta instancia, en orden de memoria.
    fn tipo(&self) -> [u8; 16];
    fn instancia(&self) -> [u8; 16];
    /// Abre el canal con anillos de estos bytes. Lo que llegue avisa con `aviso`.
    fn abrir(&mut self, envio: usize, recepcion: usize, datos: &[u8], avisos: &Avisos, aviso: u32) -> Result<(), Fallo>;
    fn cerrar(&mut self) -> Result<(), Fallo>;
    /// Manda un paquete; `Causa::Lleno` si no hay lugar en el anillo.
    fn enviar(&self, transaccion: u64, datos: &[u8], pide_respuesta: bool) -> Result<(), Fallo>;
    fn enviar_con_paginas(&self, transaccion: u64, datos: &[u8], rangos: &[RangoVmbus]) -> Result<(), Fallo>;
    fn completar(&self, transaccion: u64, datos: &[u8]) -> Result<(), Fallo>;
    /// Manda `datos` con `carga` aparte, en páginas propias del canal, para lo que
    /// el aparato lee por direcciones físicas. Siempre pide respuesta: las páginas
    /// se sueltan al llegar el completado con esa `transaccion`, que no puede
    /// repetir la de otra carga pendiente.
    fn enviar_con_datos(&self, transaccion: u64, datos: &[u8], carga: &[u8]) -> Result<(), Fallo> {
        let _ = (transaccion, datos, carga);
        Err(Fallo::no_soportado("este canal de VMBus no lleva carga aparte"))
    }
    /// El dominio de DMA con que se fija la memoria que va por páginas
    /// (`enviar_con_paginas`): sus direcciones de bus son las del huésped.
    fn dma(&self) -> Result<Dma, Fallo> {
        Err(Fallo::no_soportado("este canal de VMBus no da un dominio de DMA"))
    }
    /// El próximo recibido; `None` si no hay.
    fn recibir(&self) -> Result<Option<PaqueteVmbus>, Fallo>;
    /// Comparte memoria con el anfitrión y devuelve su GPADL.
    fn compartir(&mut self, memoria: &Memoria, largo: usize) -> Result<u32, Fallo>;
    fn dejar_de_compartir(&mut self, gpadl: u32) -> Result<(), Fallo>;
    /// `true` si el anfitrión retiró el aparato.
    fn retirado(&self) -> bool;
    /// Un tramo de al menos `bytes`, alineado a 1 MiB, que queda de este canal
    /// mientras exista; pedirlo otra vez devuelve el mismo si alcanza.
    fn pedir_tramo_mmio(&mut self, bytes: usize) -> Result<TramoMmio, Fallo> {
        let _ = bytes;
        Err(Fallo::no_soportado("este canal de VMBus no reparte direcciones para aparatos"))
    }
    /// El subcanal `indice` (desde 1) de este canal, una vez que el aparato pidió
    /// al anfitrión que los ofrezca. Se maneja como un canal más.
    fn subcanal(&mut self, indice: u16) -> Result<Box<dyn CanalVmbus>, Fallo> {
        let _ = indice;
        Err(Fallo::no_soportado("este canal de VMBus no tiene subcanales"))
    }
}
