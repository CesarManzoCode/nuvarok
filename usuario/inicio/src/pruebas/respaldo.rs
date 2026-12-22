//! Memoria de respaldo e intercambio: pruebas en la zona propia de la partición NUVAROK-PRUEBAS de la USB
//! de arranque (`zona_usb`) y en discos en memoria.

use biblioteca::Inicio;

use super::usb::Prueba as Usb;
use crate::ctx::Ctx;
use crate::informe::Informe;
use crate::zona_usb::ZonaUsb;

pub fn ejecutar(_informe: &mut Informe, _ctx: &Ctx, _inicio: &Inicio, _usb: Option<&Usb>, _zona: Option<&ZonaUsb>) {}
