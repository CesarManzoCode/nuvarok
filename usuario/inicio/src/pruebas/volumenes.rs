//! Volúmenes lógicos (LVM): pruebas en la zona propia de la partición NUVAROK-PRUEBAS de la USB
//! de arranque (`zona_usb`) y en discos en memoria.

use super::usb::Prueba as Usb;
use crate::informe::Informe;
use crate::zona_usb::ZonaUsb;

pub fn ejecutar(_informe: &mut Informe, _usb: Option<&Usb>, _zona: Option<&ZonaUsb>) {}
