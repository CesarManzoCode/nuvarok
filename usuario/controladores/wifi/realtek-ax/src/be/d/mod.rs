//! El RTL8922D (802.11be, PCIe). Comparte con el 8922A el formato de la memoria
//! de fábrica, el de la imagen del firmware y el envío de sus partes; el
//! encendido, el enlace y la preparación para la carga son suyos.
//!
//! La banda base, la radio y su calibración también tienen lo suyo aquí.

pub mod ahorro;
mod carga;
pub mod encendido;
pub mod enlace;
pub mod mac;
pub mod phy;

use controlador::fallo::{Con, Fallo};
use realtek_wifi::{Camino, Regs};

use crate::archivo::{Archivo, Imagen};
use crate::chip::Parametros;
use crate::efuse::Fabrica;
use crate::encendido::xtal_leer;
use crate::ordenes::Ordenes;
use crate::red::Firmware;
use crate::transporte::Bus;

/// La clase de imagen de la segunda revisión del silicio analógico.
const CLASE_NORMAL: u8 = 1;
const CLASE_NORMAL_B: u8 = 14;
/// Las variantes del silicio digital (`cid`) y del analógico (`aid`).
const CID_7025: u8 = 0x74;
const CID_7090: u8 = 0x79;
const AID_7060: u16 = 0x7060;
const AID_7102: u16 = 0x7102;

/// El firmware de la variante de una sola palabra: la que llega con los
/// identificadores PCI 0x892d y 0x882d.
pub const FIRMWARE_VS: &[&str] = &["rtw89/rtw8922ds_fw-1.bin", "rtw89/rtw8922ds_fw.bin"];

/// Qué silicio es: la variante digital, la analógica y su corte, y si es la de
/// una sola palabra.
#[derive(Clone, Copy)]
pub struct Silicio {
    pub cid: u8,
    pub aid: u16,
    pub acv: u8,
    pub vs: bool,
}

/// Lee las variantes; se puede antes de encender el MAC.
pub fn silicio<T: Camino + ?Sized>(r: &mut Regs<T>, vs: bool) -> Result<Silicio, Fallo> {
    let cid = r.l32(0x00fc) as u8;
    r.comprobar("leer el identificador del silicio")?;
    let acv = xtal_leer(r, 0x41)? & 0x0f;
    let bajo = xtal_leer(r, 0xfd)?;
    let alto = xtal_leer(r, 0xfe)?;
    Ok(Silicio { cid, aid: u16::from_le_bytes([bajo, alto]), acv, vs })
}

/// La imagen que le toca: la segunda revisión analógica de cada variante usa la
/// marcada como «B».
pub fn imagen(archivo: &Archivo, silicio: Silicio, corte: u8) -> Result<Imagen, Fallo> {
    let segunda = if silicio.vs { AID_7060 } else { AID_7102 };
    let clase = if silicio.aid == segunda { CLASE_NORMAL_B } else { CLASE_NORMAL };
    archivo.elegir_clases(corte, &[clase])
}

/// Carga el firmware, prepara el MAC y el enlace y enciende la banda base y la
/// radio, que quedan listas para sintonizar.
#[allow(clippy::too_many_arguments)]
pub fn arrancar(
    r: &mut Regs<Bus>,
    par: &'static Parametros,
    archivo: &Archivo,
    imagen: &Imagen,
    ordenes: &mut Ordenes,
    fabrica: &Fabrica,
    corte: u8,
    silicio: Silicio,
) -> Result<phy::Banda, Fallo> {
    carga::cargar(r, corte, imagen, archivo).con("cargar el firmware")?;
    mac::preparar(r, corte, silicio.vs).con("preparar el MAC")?;
    Firmware { r: &mut *r, par, ordenes: &mut *ordenes }.preparar_acuses()?;
    enlace::abrir(r)?;
    ordenes.ajustar_descarga(r, par)?;
    phy::encender(r, par, archivo, ordenes, fabrica, corte, silicio.acv, silicio.cid).con("encender la radio")
}

/// Para el procesador y el motor del enlace antes de apagar.
pub fn parar(r: &mut Regs<Bus>) {
    carga::parar(r);
}
