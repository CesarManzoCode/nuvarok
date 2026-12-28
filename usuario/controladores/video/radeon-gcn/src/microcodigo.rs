//! Los archivos de microcódigo de AMD: una cabecera común con el largo y el
//! lugar de los datos, y detrás lo propio de cada bloque (`amdgpu_ucode.h`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Firmware;
use controlador::fallo::{Con, Fallo};

use crate::chip::Chip;

pub struct Microcodigo {
    pub nombre: String,
    bytes: Vec<u8>,
    pub version: u32,
    datos_en: usize,
    datos_largo: usize,
}

impl Microcodigo {
    pub fn leer(firmware: &Firmware, chip: Chip, bloque: &str) -> Result<Microcodigo, Fallo> {
        Microcodigo::leer_archivo(firmware, &format!("amdgpu/{}_{bloque}.bin", chip.microcodigo()))
    }

    pub fn leer_archivo(firmware: &Firmware, nombre: &str) -> Result<Microcodigo, Fallo> {
        let bytes = firmware.leer(nombre).con(&format!("microcódigo {nombre}"))?;
        let mut m = Microcodigo { nombre: String::from(nombre), bytes, version: 0, datos_en: 0, datos_largo: 0 };
        m.version = m.u32_en(16)?;
        m.datos_largo = m.u32_en(20)? as usize;
        m.datos_en = m.u32_en(24)? as usize;
        if m.datos_en.checked_add(m.datos_largo).is_none_or(|fin| fin > m.bytes.len()) || m.datos_largo % 4 != 0 {
            return Err(Fallo::protocolo(format!(
                "{nombre}: {} bytes de datos en {:#x} no caben en {} bytes",
                m.datos_largo,
                m.datos_en,
                m.bytes.len()
            )));
        }
        Ok(m)
    }

    /// Un campo de la cabecera.
    pub fn u32_en(&self, en: usize) -> Result<u32, Fallo> {
        match self.bytes.get(en..en.saturating_add(4)) {
            Some(b) => Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            None => Err(Fallo::protocolo(format!("{}: se acaba en el byte {}", self.nombre, self.bytes.len()))),
        }
    }

    /// Los datos del microcódigo, en palabras.
    pub fn palabras(&self) -> impl Iterator<Item = u32> + '_ {
        self.tramo(self.datos_en, self.datos_largo)
    }

    pub fn cantidad(&self) -> usize {
        self.datos_largo / 4
    }

    /// Las palabras de `largo` bytes desde `en`, recortadas al archivo.
    pub fn tramo(&self, en: usize, largo: usize) -> impl Iterator<Item = u32> + '_ {
        let desde = en.min(self.bytes.len());
        let hasta = en.saturating_add(largo).min(self.bytes.len());
        self.bytes[desde..hasta].chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}
