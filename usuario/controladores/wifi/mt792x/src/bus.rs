//! Lo que el controlador pide a cualquiera de los dos buses.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::{Acceso, ErrorTx};
use mediatek_wifi::mcu::Mensajero;
use mediatek_wifi::registros::Bus;

/// Lo recogido tras un aviso.
#[derive(Default)]
pub struct Llegada {
    /// Paquetes del chip, con su descriptor de recepción delante.
    pub paquetes: Vec<Vec<u8>>,
    /// Accesos (bit por `Acceso`) donde volvió a haber lugar.
    pub hay_lugar: u8,
    /// Envíos que el chip soltó sin poder entregarlos.
    pub fallidas: u64,
    /// Quedó más de lo que se entrega de una vez.
    pub quedan: bool,
}

pub trait Transporte: Bus + Mensajero + Send + 'static {
    /// El descriptor de envío es el largo (USB y SDIO).
    fn es_usb(&self) -> bool;
    fn bus(&self) -> &'static str {
        if self.es_usb() { "USB" } else { "PCIe" }
    }
    /// Los trozos en que se manda el firmware.
    fn trozo(&self) -> usize {
        4096
    }
    /// Entre cargar el parche y el firmware.
    fn tras_parche(&mut self) -> Result<(), Fallo> {
        Ok(())
    }
    /// Las páginas de envío que dice tener el firmware.
    fn recursos(&mut self, _dato: &[u8]) {}
    /// Identificador y revisión del chip, leídos al abrirlo.
    fn chip(&self) -> (u16, u8);
    /// Reinicia la radio y deja listo el camino de órdenes y datos, antes de
    /// cargar el firmware.
    fn preparar(&mut self) -> Result<(), Fallo>;
    /// El firmware ya corre.
    fn firmware_listo(&mut self);
    /// Manda una trama con su descriptor ya armado. `cola`: la del acceso.
    fn transmitir(&mut self, txd: &[u32; 16], trama: &[u8], acceso: Acceso) -> Result<(), ErrorTx>;
    /// Recoge lo llegado tras el aviso `numero`.
    fn recoger(&mut self, numero: u32) -> Llegada;
    /// Paquetes guardados durante una espera.
    fn hay_pendientes(&self) -> bool;
    /// Deja de mover datos (antes de reiniciar o soltar la memoria).
    fn detener(&mut self);
    /// Antes de que el sistema duerma.
    fn dormir(&mut self) -> Vec<String>;
    fn despertar(&mut self) -> Result<(), Fallo>;
    fn presente(&mut self) -> bool;
    /// Estado para el diario.
    fn resumen(&self) -> String;
}

/// Los que hablan como el MT7925 (connac3): él y el MT7927.
pub fn es_siete(chip: u16) -> bool {
    matches!(chip, 0x7925 | 0x7927)
}
