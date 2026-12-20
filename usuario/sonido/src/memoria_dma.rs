//! Memoria del aparato: registros mapeados (`Mapa`) y memoria contigua con
//! dirección de bus en el dominio DMA del aparato (`Dma`).

use alloc::format;
use core::arch::asm;
use core::ptr;

use biblioteca as nv;
use nv::interfaz::{FIJAR_CONTIGUO, mapeo};
use nv::{DominioDma, Error, Fijacion, Memoria};

use crate::fallo::{Con, Fallo};

/// Mapeo de un objeto de memoria en este proceso; se desmapea al soltarlo.
pub struct Mapa {
    direccion: usize,
    largo: usize,
    _memoria: Memoria,
}

impl Mapa {
    pub fn nuevo(memoria: Memoria, largo: usize, permisos: u32) -> Result<Mapa, Error> {
        let direccion = nv::memoria::mapear(&memoria, 0, largo, permisos)?;
        Ok(Mapa { direccion, largo, _memoria: memoria })
    }

    pub fn direccion(&self) -> usize {
        self.direccion
    }

    pub fn largo(&self) -> usize {
        self.largo
    }

    fn en(&self, desplazamiento: usize, ancho: usize) -> usize {
        assert!(
            desplazamiento + ancho <= self.largo && desplazamiento % ancho == 0,
            "acceso de {} bytes en {:#x} fuera o desalineado en un mapeo de {:#x} bytes",
            ancho,
            desplazamiento,
            self.largo
        );
        self.direccion + desplazamiento
    }

    // SEGURIDAD de todos los accesos: la dirección está dentro de un mapeo propio
    // vivo mientras viva `self`, alineada a su ancho (comprobado en `en`).
    pub fn leer8(&self, d: usize) -> u8 {
        unsafe { ptr::read_volatile(self.en(d, 1) as *const u8) }
    }
    pub fn leer16(&self, d: usize) -> u16 {
        unsafe { ptr::read_volatile(self.en(d, 2) as *const u16) }
    }
    pub fn leer32(&self, d: usize) -> u32 {
        unsafe { ptr::read_volatile(self.en(d, 4) as *const u32) }
    }
    pub fn escribir8(&self, d: usize, v: u8) {
        unsafe { ptr::write_volatile(self.en(d, 1) as *mut u8, v) }
    }
    pub fn escribir16(&self, d: usize, v: u16) {
        unsafe { ptr::write_volatile(self.en(d, 2) as *mut u16, v) }
    }
    pub fn escribir32(&self, d: usize, v: u32) {
        unsafe { ptr::write_volatile(self.en(d, 4) as *mut u32, v) }
    }
}

/// Vacía de la caché del procesador las líneas del rango (y espera a que
/// termine). Se usa antes de que el aparato lea lo que escribimos y antes de
/// que leamos lo que el aparato escribió: no se supone que el DMA del aparato
/// vea la caché (puede ir sin espionaje).
pub fn vaciar_cache(direccion: usize, largo: usize) {
    let fin = direccion + largo;
    let mut p = direccion & !63;
    while p < fin {
        // SEGURIDAD: `clflush` sobre una dirección mapeada de este proceso; no cambia el contenido.
        unsafe { asm!("clflush [{0}]", in(reg) p, options(nostack, preserves_flags)) };
        p += 64;
    }
    // SEGURIDAD: solo ordena accesos a memoria.
    unsafe { asm!("mfence", options(nostack, preserves_flags)) };
}

/// Memoria contigua en cero, mapeada para este proceso y fijada en el
/// dominio DMA del aparato.
pub struct Dma {
    mapa: Mapa,
    _fijacion: Fijacion,
    bus: u64,
}

impl Dma {
    pub fn nueva(dominio: &DominioDma, largo: usize, para: &str) -> Result<Dma, Fallo> {
        let largo = (largo + 4095) & !4095;
        let memoria = Memoria::contigua(dominio, largo as u64, 0)
            .con(&format!("MemoriaContigua({} bytes para {})", largo, para))?;
        let mut direcciones = [0u64; 1];
        let fijacion = dominio
            .fijar(&memoria, 0, largo as u64, mapeo::LEER | mapeo::ESCRIBIR, FIJAR_CONTIGUO, &mut direcciones)
            .con(&format!("DominioFijar({} bytes para {})", largo, para))?;
        let mapa = Mapa::nuevo(memoria, largo, mapeo::LEER | mapeo::ESCRIBIR)
            .con(&format!("EspacioMapear({} bytes para {})", largo, para))?;
        Ok(Dma { mapa, _fijacion: fijacion, bus: direcciones[0] })
    }

    /// Dirección de bus del comienzo.
    pub fn bus(&self) -> u64 {
        self.bus
    }

    /// Escribe y deja los datos fuera de la caché, listos para el aparato.
    pub fn escribir(&self, desplazamiento: usize, datos: &[u8]) {
        assert!(desplazamiento + datos.len() <= self.mapa.largo(), "escritura fuera de la memoria DMA");
        let destino = self.mapa.direccion() + desplazamiento;
        // SEGURIDAD: el rango está dentro del mapeo propio de lectura y escritura.
        unsafe { ptr::copy_nonoverlapping(datos.as_ptr(), destino as *mut u8, datos.len()) };
        vaciar_cache(destino, datos.len());
    }

    /// Pone a cero un rango y lo deja fuera de la caché.
    pub fn poner_cero(&self, desplazamiento: usize, largo: usize) {
        assert!(desplazamiento + largo <= self.mapa.largo(), "borrado fuera de la memoria DMA");
        let destino = self.mapa.direccion() + desplazamiento;
        // SEGURIDAD: el rango está dentro del mapeo propio de lectura y escritura.
        unsafe { ptr::write_bytes(destino as *mut u8, 0, largo) };
        vaciar_cache(destino, largo);
    }

    /// Lee lo que el aparato escribió (invalida antes las líneas del rango).
    pub fn leer(&self, desplazamiento: usize, destino: &mut [u8]) {
        assert!(desplazamiento + destino.len() <= self.mapa.largo(), "lectura fuera de la memoria DMA");
        let origen = self.mapa.direccion() + desplazamiento;
        vaciar_cache(origen, destino.len());
        // SEGURIDAD: el rango está dentro del mapeo propio de lectura y escritura.
        unsafe { ptr::copy_nonoverlapping(origen as *const u8, destino.as_mut_ptr(), destino.len()) };
    }
}
