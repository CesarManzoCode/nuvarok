//! La base del manejador: el aparato PCI, sus registros por bloque, la tabla de
//! descubrimiento, el BIOS de video y el reparto de la memoria de video. Las
//! demás partes (`atom`, `pantalla`, `gpu`…) solo ven los tipos de `interfaz`.

pub mod aparato;
pub mod bios;
pub mod chips;
pub mod descubrimiento;
pub mod memoria;
pub mod registros;

use alloc::format;

use biblioteca as nv;
use nv::interfaz::mapeo;
use nv::{Error, Memoria};

use crate::interfaz::{Falla, R};

/// Agrega a un error del núcleo la operación que lo devolvió.
pub trait Con<T> {
    fn con(self, que: &str) -> R<T>;
}

impl<T> Con<T> for Result<T, Error> {
    fn con(self, que: &str) -> R<T> {
        self.map_err(|e| Falla::nueva(format!("{}: {:?} ({})", que, e, e.nombre())))
    }
}

/// Un objeto de memoria mapeado en este proceso; se desmapea al soltarlo.
pub struct Mapa {
    direccion: usize,
    largo: usize,
    memoria: Memoria,
}

impl Mapa {
    /// Mapea `largo` bytes desde el comienzo de `memoria`, para leer y, si
    /// `escribir`, para escribir.
    pub fn nuevo(memoria: Memoria, largo: usize, escribir: bool, que: &str) -> R<Mapa> {
        let permisos = if escribir { mapeo::LEER | mapeo::ESCRIBIR } else { mapeo::LEER };
        let direccion = nv::memoria::mapear(&memoria, 0, largo, permisos).con(que)?;
        Ok(Mapa { direccion, largo, memoria })
    }

    pub fn largo(&self) -> usize {
        self.largo
    }

    pub fn memoria(&self) -> &Memoria {
        &self.memoria
    }

    /// Puntero a `desplazamiento`, con `ancho` bytes dentro del mapeo.
    pub fn en(&self, desplazamiento: usize, ancho: usize) -> *mut u8 {
        assert!(
            desplazamiento.checked_add(ancho).is_some_and(|fin| fin <= self.largo),
            "video: acceso de {} bytes en {:#x} fuera de un mapeo de {:#x} bytes",
            ancho,
            desplazamiento,
            self.largo
        );
        (self.direccion + desplazamiento) as *mut u8
    }

    pub fn leer32(&self, desplazamiento: usize) -> u32 {
        // SEGURIDAD: `en` comprueba que los 4 bytes están dentro del mapeo vivo
        // y los desplazamientos de registros y de datos son múltiplos de 4.
        unsafe { core::ptr::read_volatile(self.en(desplazamiento, 4) as *const u32) }
    }

    pub fn escribir32(&self, desplazamiento: usize, valor: u32) {
        // SEGURIDAD: igual que en `leer32`.
        unsafe { core::ptr::write_volatile(self.en(desplazamiento, 4) as *mut u32, valor) }
    }

    pub fn escribir64(&self, desplazamiento: usize, valor: u64) {
        // SEGURIDAD: igual que en `leer32`, con 8 bytes alineados.
        unsafe { core::ptr::write_volatile(self.en(desplazamiento, 8) as *mut u64, valor) }
    }

    /// Copia bytes desde el mapeo, de a 4 (vale para MMIO y memoria de video).
    pub fn copiar_desde(&self, desplazamiento: usize, destino: &mut [u8]) {
        for (i, trozo) in destino.chunks_mut(4).enumerate() {
            let palabra = self.leer32(desplazamiento + i * 4).to_le_bytes();
            trozo.copy_from_slice(&palabra[..trozo.len()]);
        }
    }
}

impl Drop for Mapa {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es de este valor y todo puntero a él sale de
        // `en`, que no sobrevive a la estructura que lo pide.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.largo) };
    }
}

/// Vacía los búferes de combinación de escrituras del procesador.
pub fn sfence() {
    // SEGURIDAD: `sfence` solo ordena escrituras.
    unsafe { core::arch::asm!("sfence", options(nostack, preserves_flags)) };
}
