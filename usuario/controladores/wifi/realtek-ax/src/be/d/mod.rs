//! El RTL8922D (802.11be, PCIe). Comparte con el 8922A el formato de la memoria
//! de fábrica, el de la imagen del firmware y el envío de sus partes; el
//! encendido, el enlace y la preparación para la carga son suyos.
//!
//! Llega hasta el firmware en marcha. La banda base, la radio y lo que va
//! detrás no están escritos: el aparato no se anuncia como radio (ctl-wifi-realtek-ax,
//! «Lo que falta»).

mod carga;
pub mod encendido;
pub mod enlace;
pub mod mac;
pub mod phy;

use alloc::format;
use alloc::string::String;

use controlador::fallo::{Causa, Fallo};
use realtek_wifi::{Camino, Regs};

use crate::archivo::{Archivo, Imagen};
use crate::efuse::Fabrica;
use crate::encendido::xtal_leer;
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

/// Qué silicio es.
#[derive(Clone, Copy)]
pub struct Silicio {
    pub cid: u8,
    pub aid: u16,
}

/// Lee las dos variantes; se puede antes de encender el MAC.
pub fn silicio<T: Camino + ?Sized>(r: &mut Regs<T>) -> Result<Silicio, Fallo> {
    let cid = r.l32(0x00fc) as u8;
    r.comprobar("leer el identificador del silicio")?;
    let bajo = xtal_leer(r, 0xfd)?;
    let alto = xtal_leer(r, 0xfe)?;
    Ok(Silicio { cid, aid: u16::from_le_bytes([bajo, alto]) })
}

/// La imagen que le toca: la segunda revisión analógica de cada variante usa la
/// marcada como «B».
fn imagen(archivo: &Archivo, silicio: Silicio, vs: bool, corte: u8) -> Result<Imagen, Fallo> {
    let segunda = if vs { AID_7060 } else { AID_7102 };
    let clase = if silicio.aid == segunda { CLASE_NORMAL_B } else { CLASE_NORMAL };
    archivo.elegir_clases(corte, &[clase])
}

/// Enciende el chip, le carga el firmware y lo deja apagado. Contesta siempre
/// con un fallo: el que impidió llegar o, si el firmware arrancó, el que dice
/// que de ahí en adelante no hay controlador.
pub fn sin_radio(r: &mut Regs<Bus>, archivo: &Archivo, fabrica: &Fabrica, corte: u8, vs: bool) -> Fallo {
    let variante = silicio(r);
    let resultado = variante.and_then(|s| -> Result<(Silicio, String), Fallo> {
        let imagen = imagen(archivo, s, vs, corte)?;
        let cargado = carga::cargar(r, corte, &imagen);
        // Se apaga haya ido como haya ido.
        carga::parar(r);
        let apagado = encendido::apagar(r);
        cargado?;
        apagado?;
        Ok((s, imagen.version))
    });
    match resultado {
        Ok((s, version)) => {
            let m = fabrica.mac;
            Fallo::nuevo(
                Causa::NoSoportado,
                format!(
                    "RTL8922D{} (cid {:#04x}, aid {:#06x}, corte {}, placa {:#04x}, MAC \
                     {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}): el firmware {} arranca, pero la banda base y la radio de \
                     este chip no están escritas",
                    if vs { "S" } else { "" }, s.cid, s.aid, corte, fabrica.rfe, m[0], m[1], m[2], m[3], m[4], m[5], version,
                ),
            )
        }
        Err(f) => f,
    }
}
