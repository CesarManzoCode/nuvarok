//! La pila 802.11 sin hardware ni servicio: tramas y elementos, canales, reglas de
//! cada país, redes encontradas, asociación, agregación, elección de tasa, WMM,
//! ahorro, radares, acciones de gestión, varios enlaces, punto de acceso y monitor.
//!
//! Son piezas que reciben bytes y contestan bytes o decisiones; quien las junta con
//! un controlador y con las claves es el servicio `wifi`. Formatos e identificadores
//! cotejados en I-071.

#![no_std]

extern crate alloc;

pub mod accion;
pub mod agregacion;
pub mod ahorro;
pub mod asociar;
pub mod canales;
pub mod capacidades;
pub mod dfs;
pub mod elementos;
pub mod mlo;
pub mod monitor;
pub mod punto;
pub mod red;
pub mod region;
pub mod reorden;
pub mod tasa;
pub mod trama;
pub mod wmm;

pub(crate) fn u16le(d: &[u8], en: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(en..en.checked_add(2)?)?.try_into().ok()?))
}

pub(crate) fn u32le(d: &[u8], en: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(en..en.checked_add(4)?)?.try_into().ok()?))
}

pub(crate) fn mac_en(d: &[u8], en: usize) -> Option<controlador::familias::wifi::Mac> {
    d.get(en..en.checked_add(6)?)?.try_into().ok()
}
