//! Qué firmware corresponde a cada chip y revisión, y cómo se lee. El nombre no
//! lleva la placa: elegirlo por placa pide datos del equipo que este servicio no
//! recibe.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Fallo, Firmware};

/// Chip, máscara de revisiones (el bit `n` es la revisión `n`) y nombre.
type Tabla = &'static [(u32, u32, &'static str)];

pub const PCIE: Tabla = &[
    (43602, !0, "brcmfmac43602-pcie"),
    (43465, !0xF, "brcmfmac4366c-pcie"),
    (0x4350, 0xFF, "brcmfmac4350c2-pcie"),
    (0x4350, !0xFF, "brcmfmac4350-pcie"),
    (43525, !0xF, "brcmfmac4365c-pcie"),
    (0x4355, 0x7FF, "brcmfmac4355-pcie"),
    (0x4355, 0x2000, "brcmfmac54591-pcie"),
    (0x4355, 0xFFFF_F800, "brcmfmac4355c1-pcie"),
    (0x4356, !0, "brcmfmac4356-pcie"),
    (43567, !0, "brcmfmac43570-pcie"),
    (43569, !0, "brcmfmac43570-pcie"),
    (43570, !0, "brcmfmac43570-pcie"),
    (0x4358, !0, "brcmfmac4358-pcie"),
    (0x4359, 0x1FF, "brcmfmac4359-pcie"),
    (0x4359, 0xFFFF_FE00, "brcmfmac4359c-pcie"),
    (0x4364, 0xF, "brcmfmac4364b2-pcie"),
    (0x4364, !0xF, "brcmfmac4364b3-pcie"),
    (0x4365, 0xF, "brcmfmac4365b-pcie"),
    (0x4365, !0xF, "brcmfmac4365c-pcie"),
    (0x4366, 0xF, "brcmfmac4366b-pcie"),
    (0x4366, !0xF, "brcmfmac4366c-pcie"),
    (43664, !0, "brcmfmac4366c-pcie"),
    (43666, !0, "brcmfmac4366c-pcie"),
    (0x4371, !0, "brcmfmac4371-pcie"),
    (43752, !0, "brcmfmac43752-pcie"),
    (0x4377, !0, "brcmfmac4377b3-pcie"),
    (0x4378, 0xF, "brcmfmac4378b1-pcie"),
    (0x4378, 0xFFFF_FFE0, "brcmfmac4378b3-pcie"),
    (0x4387, !0, "brcmfmac4387c2-pcie"),
    (0x4388, 0xF, "brcmfmac4388b0-pcie"),
    (0x4388, !0xF, "brcmfmac4388c0-pcie"),
];

pub const USB: Tabla = &[
    (43143, !0, "brcmfmac43143"),
    (43235, 0x8, "brcmfmac43236b"),
    (43236, 0x8, "brcmfmac43236b"),
    (43238, 0x8, "brcmfmac43236b"),
    (43242, !0, "brcmfmac43242a"),
    (43566, !0, "brcmfmac43569"),
    (43569, !0, "brcmfmac43569"),
    (0x4373, !0, "brcmfmac4373"),
];

/// El nombre base (sin extensión) para un chip.
pub fn base(tabla: Tabla, chip: u32, rev: u32) -> Result<&'static str, Fallo> {
    tabla
        .iter()
        .find(|(c, mascara, _)| *c == chip && rev < 32 && mascara & (1 << rev) != 0)
        .map(|t| t.2)
        .ok_or_else(|| {
            Fallo::no_soportado(&format!(
                "no se conoce firmware para {} revisión {rev}",
                broadcom_bus::nombre_de_chip(chip)
            ))
        })
}

/// El archivo `brcm/<base><extensión>`, que tiene que estar.
pub fn leer(firmware: &Firmware, base: &str, extension: &str) -> Result<Vec<u8>, Fallo> {
    firmware.leer(&format!("brcm/{base}{extension}"))
}

/// Como `leer`, para los que solo algunas placas necesitan.
pub fn si_esta(firmware: &Firmware, base: &str, extension: &str) -> Option<(String, Vec<u8>)> {
    let nombre = format!("brcm/{base}{extension}");
    let datos = firmware.leer(&nombre).ok()?;
    Some((nombre, datos))
}
