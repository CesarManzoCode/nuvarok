//! Qué chip es cada nombre ACPI y cada periférico SoundWire.

use crate::Reconocido;

pub(crate) fn por_acpi(id: &str, spi: bool, direccion: u16) -> Option<Reconocido> {
    let _ = (id, spi, direccion);
    None
}

pub(crate) fn por_soundwire(fabricante: u16, pieza: u16) -> Option<Reconocido> {
    let _ = (fabricante, pieza);
    None
}
