//! Lo que cada vía hace además de los registros: preparar sus colas, mandar
//! paquetes (descriptor y datos seguidos) y entregar lo recibido en bloques con
//! sus descriptores de recepción delante.

use alloc::vec::Vec;

use controlador::fallo::Fallo;
use realtek_wifi::{Camino, Cola};

/// Los avisos del módulo.
pub const AVISO_IRQ: u32 = 0;
pub const AVISO_USB_RX: u32 = 1;
pub const AVISO_USB_TX: u32 = 2;
pub const AVISO_RETIRO: u32 = 3;

pub trait Transporte: Camino {
    /// Deja las colas listas y puestas en el chip; antes de encender el MAC y
    /// otra vez tras cargar el firmware.
    fn preparar(&mut self) -> Result<(), Fallo>;
    /// Empieza a recibir y a avisar.
    fn arrancar(&mut self) -> Result<(), Fallo>;
    /// Deja de recibir y suelta lo encolado.
    fn parar(&mut self);
    /// `paquete` es el descriptor de envío y la trama; `Causa::Lleno` si no cabe.
    fn enviar(&mut self, cola: Cola, paquete: Vec<u8>, descriptor: usize) -> Result<(), Fallo>;
    /// Atiende un aviso: agrega a `recibido` los bloques leídos; `true` si se
    /// liberó lugar en alguna cola de envío.
    fn atender(&mut self, numero: u32, datos: [u64; 4], recibido: &mut Vec<Vec<u8>>) -> bool;
    /// Puntos bulk de salida (USB), que deciden el reparto de colas.
    fn salidas(&self) -> usize {
        0
    }
    /// 1 para USB de 12 Mb/s, 2 para 480, 3 para 5 Gb/s o más.
    fn velocidad_usb(&self) -> u8 {
        0
    }
    fn ausente(&mut self) -> bool;
    /// Lo que la vía tiene que contar.
    fn describir(&self) -> alloc::string::String;
}
