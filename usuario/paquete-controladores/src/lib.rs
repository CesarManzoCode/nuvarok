//! Lo que comparten los módulos de controlador, el servicio `catalogo` y la
//! herramienta que arma los paquetes (`herramientas/empaquetar-controladores`):
//!
//! - `regla`: con qué aparatos trabaja un módulo (`Regla`), qué es un aparato
//!   (`Identidad`) y cuánto se parecen.
//! - `ficha`: lo que cada módulo dice de sí en una sección de su archivo.
//! - `indice`: la forma de `CONTROLADORES.PAQ` y `ARRANQUE.PAQ`.
//!
//! Sin dependencias, para que valga igual en Nuvarok que en la máquina que
//! construye. Declaraciones: `controlador`, `catalogo` y
//! `empaquetar-controladores`.

#![no_std]

extern crate alloc;

pub mod ficha;
pub mod indice;
pub mod regla;

/// Identifica la construcción de la que salió un módulo: compilador e
/// interfaz. Dos piezas con la misma huella se pueden pasar tipos de Rust.
pub type Huella = [u8; 16];

/// Una huella como texto, para los mensajes.
pub fn texto_huella(h: &Huella) -> alloc::string::String {
    h.iter().map(|b| alloc::format!("{:02x}", b)).collect()
}

/// Bytes de un nombre de módulo en su ficha y en los índices.
pub const LARGO_NOMBRE: usize = 48;
/// Bytes de un nombre de familia.
pub const LARGO_FAMILIA: usize = 16;

/// `texto` en un arreglo fijo relleno con ceros. Si no cabe, no compila (en una
/// constante) o termina en pánico.
pub const fn fijo<const N: usize>(texto: &str) -> [u8; N] {
    let bytes = texto.as_bytes();
    assert!(bytes.len() <= N, "el texto no cabe en su lugar");
    let mut fijo = [0u8; N];
    let mut i = 0;
    while i < bytes.len() {
        fijo[i] = bytes[i];
        i += 1;
    }
    fijo
}

/// El texto de un arreglo fijo, sin los ceros del final.
pub fn de_fijo(bytes: &[u8]) -> &str {
    let largo = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..largo]).unwrap_or("")
}

/// Lector de enteros little-endian que nunca se sale de los bytes.
pub(crate) struct Lector<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) en: usize,
}

impl<'a> Lector<'a> {
    pub(crate) fn nuevo(bytes: &'a [u8]) -> Lector<'a> {
        Lector { bytes, en: 0 }
    }

    pub(crate) fn tomar(&mut self, largo: usize) -> Option<&'a [u8]> {
        let fin = self.en.checked_add(largo)?;
        let trozo = self.bytes.get(self.en..fin)?;
        self.en = fin;
        Some(trozo)
    }

    pub(crate) fn fijo<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.tomar(N)?.try_into().ok()
    }

    pub(crate) fn u16(&mut self) -> Option<u16> {
        self.fijo().map(u16::from_le_bytes)
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        self.fijo().map(u32::from_le_bytes)
    }

    pub(crate) fn u64(&mut self) -> Option<u64> {
        self.fijo().map(u64::from_le_bytes)
    }
}
