//! Memoria para DMA del controlador: un bloque contiguo del dominio del
//! aparato (aislado por la IOMMU), fijado una sola vez y repartido en trozos
//! de 256 bytes con un mapa de bits. Todo lo que el controlador lee o escribe
//! (DCBAA, scratchpads, anillos, contextos, búferes de transferencias) sale de
//! aquí, así que la IOMMU solo deja pasar esta memoria.

use alloc::format;
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

use biblioteca as nv;
use nv::interfaz::{FIJAR_CONTIGUO, mapeo};
use nv::{DominioDma, Fijacion, Memoria};

use crate::error::{Causa, ErrorUsb, R};

/// Tamaño de la unidad de reparto.
pub const UNIDAD: usize = 256;
/// Tamaño de página.
pub const PAGINA: usize = 4096;
/// Tamaños que se intentan para el bloque, del mayor al menor.
const TAMANOS: [usize; 4] = [2 * 1024 * 1024, 1024 * 1024, 512 * 1024, 256 * 1024];
/// Palabras del mapa de bits para el bloque mayor.
const PALABRAS: usize = TAMANOS[0] / UNIDAD / 64;

/// Un trozo de la memoria DMA.
#[derive(Clone, Copy, Debug)]
pub struct Bloque {
    /// Desplazamiento desde el comienzo del bloque.
    pub desplazamiento: usize,
    /// Bytes reservados (múltiplo de `UNIDAD`).
    pub largo: usize,
    /// Dirección en este proceso.
    pub virt: usize,
    /// Dirección de bus (la que ve el controlador).
    pub bus: u64,
}

impl Bloque {
    pub fn ptr(&self) -> *mut u8 {
        self.virt as *mut u8
    }

    /// Dirección de bus de un desplazamiento dentro del trozo.
    pub fn bus_en(&self, desplazamiento: usize) -> u64 {
        self.bus + desplazamiento as u64
    }

    /// Escribe `valor` (little endian) en el desplazamiento.
    pub fn escribir32(&self, desplazamiento: usize, valor: u32) {
        if desplazamiento + 4 <= self.largo {
            // SEGURIDAD: la dirección está dentro del trozo reservado, alineada
            // a 4 por quien llama; la memoria la comparte el controlador, por
            // eso la escritura es volátil.
            unsafe { core::ptr::write_volatile((self.virt + desplazamiento) as *mut u32, valor) };
        }
    }

    pub fn escribir64(&self, desplazamiento: usize, valor: u64) {
        if desplazamiento + 8 <= self.largo {
            // SEGURIDAD: como `escribir32`, alineada a 8 por quien llama.
            unsafe { core::ptr::write_volatile((self.virt + desplazamiento) as *mut u64, valor) };
        }
    }

    pub fn leer32(&self, desplazamiento: usize) -> u32 {
        if desplazamiento + 4 <= self.largo {
            // SEGURIDAD: como `escribir32`.
            unsafe { core::ptr::read_volatile((self.virt + desplazamiento) as *const u32) }
        } else {
            0
        }
    }

    /// Pone el trozo en ceros.
    pub fn limpiar(&self) {
        // SEGURIDAD: el rango es todo el trozo reservado, de este proceso.
        unsafe { core::ptr::write_bytes(self.virt as *mut u8, 0, self.largo) };
    }

    /// Copia bytes al trozo.
    pub fn copiar_a(&self, desplazamiento: usize, datos: &[u8]) {
        if desplazamiento + datos.len() <= self.largo {
            // SEGURIDAD: el rango está dentro del trozo reservado y `datos` es
            // memoria propia del programa, que no se superpone con él.
            unsafe {
                core::ptr::copy_nonoverlapping(datos.as_ptr(), (self.virt + desplazamiento) as *mut u8, datos.len())
            };
        }
    }

    /// Los primeros `largo` bytes del trozo, que el controlador ya terminó de
    /// escribir (llegó el evento de su transferencia).
    pub fn a_vec(&self, largo: usize) -> Vec<u8> {
        fence(Ordering::Acquire);
        // SEGURIDAD: el rango está dentro del trozo reservado y, terminada la
        // transferencia, ya nadie lo escribe mientras se copia.
        unsafe { core::slice::from_raw_parts(self.virt as *const u8, largo.min(self.largo)) }.to_vec()
    }
}

/// La memoria DMA de un controlador.
pub struct PoolDma {
    memoria: Memoria,
    _fijacion: Fijacion,
    dominio: DominioDma,
    virt: usize,
    bus: u64,
    largo: usize,
    mapa: [u64; PALABRAS],
    /// Unidades en uso.
    en_uso: usize,
}

impl PoolDma {
    /// Reserva el bloque, lo mapea en este proceso y lo fija en el dominio.
    /// `bits`: los de dirección que usa el aparato; un bloque que quede más
    /// arriba se rechaza.
    pub fn nuevo(dominio: DominioDma, bits: u32) -> R<PoolDma> {
        let mut ultimo = ErrorUsb::nuevo("MemoriaContigua", Causa::Recursos);
        for &tamano in TAMANOS.iter() {
            let memoria = match Memoria::contigua(&dominio, tamano as u64, 0) {
                Ok(m) => m,
                Err(e) => {
                    ultimo = ErrorUsb::nucleo(format!("MemoriaContigua({} KiB)", tamano / 1024), e);
                    continue;
                }
            };
            let mut direcciones = [0u64; 1];
            let fijacion = dominio
                .fijar(&memoria, 0, tamano as u64, mapeo::LEER | mapeo::ESCRIBIR, FIJAR_CONTIGUO, &mut direcciones)
                .map_err(|e| ErrorUsb::nucleo(format!("DominioFijar({} KiB)", tamano / 1024), e))?;
            if bits < 64 && (direcciones[0] + tamano as u64 - 1) >> bits != 0 {
                return Err(ErrorUsb::nuevo(
                    format!("la memoria DMA quedó en {:#x} y el controlador solo llega a {} bits", direcciones[0], bits),
                    Causa::NoSoportado,
                ));
            }
            let virt = nv::memoria::mapear(&memoria, 0, tamano, mapeo::LEER | mapeo::ESCRIBIR)
                .map_err(|e| ErrorUsb::nucleo(format!("EspacioMapear({} KiB de DMA)", tamano / 1024), e))?;
            let mut pool = PoolDma {
                memoria,
                _fijacion: fijacion,
                dominio,
                virt,
                bus: direcciones[0],
                largo: tamano,
                mapa: [0; PALABRAS],
                en_uso: 0,
            };
            // Lo que sobra del mapa de bits (tamaños menores) queda como ocupado.
            let unidades = tamano / UNIDAD;
            for u in unidades..PALABRAS * 64 {
                pool.mapa[u / 64] |= 1 << (u % 64);
            }
            return Ok(pool);
        }
        Err(ultimo)
    }

    /// Aparta para siempre la última página, por un controlador que lee más allá
    /// del final de un anillo: así nunca se sale de lo que la IOMMU le deja ver.
    pub fn apartar_final(&mut self) {
        let unidades = self.largo / UNIDAD;
        for u in unidades - PAGINA / UNIDAD..unidades {
            if !self.ocupada(u) {
                self.mapa[u / 64] |= 1 << (u % 64);
                self.en_uso += 1;
            }
        }
    }

    /// El dominio DMA del aparato.
    pub fn dominio(&self) -> &DominioDma {
        &self.dominio
    }

    pub fn largo(&self) -> usize {
        self.largo
    }

    pub fn bus(&self) -> u64 {
        self.bus
    }

    /// Bytes libres.
    pub fn libre(&self) -> usize {
        self.largo - self.en_uso * UNIDAD
    }

    fn ocupada(&self, unidad: usize) -> bool {
        self.mapa[unidad / 64] & (1 << (unidad % 64)) != 0
    }

    /// Reserva `bytes` (redondeado a la unidad) alineados a `alineacion`
    /// (potencia de dos) respecto de la dirección de bus. El trozo sale en ceros.
    pub fn reservar(&mut self, bytes: usize, alineacion: usize) -> R<Bloque> {
        let bloque = self.reservar_sin_limpiar(bytes, alineacion)?;
        bloque.limpiar();
        Ok(bloque)
    }

    /// Como `reservar`, con lo que hubiera antes en el trozo: para los búferes
    /// de transferencias, de los que solo se usa lo que se escribió.
    pub fn reservar_sin_limpiar(&mut self, bytes: usize, alineacion: usize) -> R<Bloque> {
        let largo = bytes.max(1).next_multiple_of(UNIDAD);
        let unidades = largo / UNIDAD;
        let paso = (alineacion.max(UNIDAD) / UNIDAD).max(1);
        let total = self.largo / UNIDAD;
        // La dirección de bus del bloque es múltiplo de la página.
        let base = (self.bus as usize) / UNIDAD;
        let mut u = 0usize;
        while u + unidades <= total {
            let desfase = (base + u) % paso;
            if desfase != 0 {
                u += paso - desfase;
                continue;
            }
            if let Some(ocupada) = (u..u + unidades).find(|&k| self.ocupada(k)) {
                u = ocupada + 1;
                continue;
            }
            for k in u..u + unidades {
                self.mapa[k / 64] |= 1 << (k % 64);
            }
            self.en_uso += unidades;
            let desplazamiento = u * UNIDAD;
            return Ok(Bloque { desplazamiento, largo, virt: self.virt + desplazamiento, bus: self.bus + desplazamiento as u64 });
        }
        Err(ErrorUsb::nuevo(
            format!("reservar {} bytes de DMA alineados a {} (libres {})", bytes, alineacion, self.libre()),
            Causa::Recursos,
        ))
    }

    /// Devuelve un trozo.
    pub fn liberar(&mut self, bloque: Bloque) {
        let inicio = bloque.desplazamiento / UNIDAD;
        let unidades = bloque.largo / UNIDAD;
        for u in inicio..inicio + unidades {
            if u / 64 < PALABRAS && self.ocupada(u) {
                self.mapa[u / 64] &= !(1 << (u % 64));
                self.en_uso = self.en_uso.saturating_sub(1);
            }
        }
    }
}

impl Drop for PoolDma {
    fn drop(&mut self) {
        // SEGURIDAD: el rango es el mapeo propio de este valor; el controlador
        // ya no lo usa (se detuvo antes de soltar el pool) y nada vivo apunta a él.
        let _ = unsafe { nv::memoria::desmapear(self.virt, self.largo) };
        let _ = &self.memoria;
    }
}
