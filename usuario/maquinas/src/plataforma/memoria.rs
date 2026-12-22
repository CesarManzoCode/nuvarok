//! La memoria del invitado: un objeto de memoria repartido en los tramos de
//! una PC, mapeado en el monitor y en la máquina virtual.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering, fence};

use biblioteca as nv;
use nv::interfaz::mapeo;
use nv::{Error, MaquinaVirtual, Memoria};

use super::mapa;
use crate::interfaz::{FueraDeMemoria, MemoriaInvitado};

/// Un tramo contiguo de memoria física del invitado.
#[derive(Clone, Copy, Debug)]
pub struct Tramo {
    pub inicio: u64,
    pub largo: u64,
    /// Desplazamiento en el objeto de memoria.
    desplazamiento: u64,
}

pub struct Ram {
    _memoria: Memoria,
    base: usize,
    tamano: usize,
    tramos: Vec<Tramo>,
}

impl Ram {
    /// Memoria de `total` bytes (múltiplo de 4 KiB, al menos 2 MiB): de 0 al
    /// hueco de vídeo, de la zona de ROM a 3 GiB y el resto a partir de 4 GiB.
    pub fn nueva(total: u64, maquina: &MaquinaVirtual) -> Result<Ram, (&'static str, Error)> {
        if total < 2 * mapa::UN_MIB || total % 4096 != 0 {
            return Err(("memoria del invitado: hace falta un múltiplo de 4 KiB de al menos 2 MiB", Error::ArgumentoInvalido));
        }
        let bajo = total.min(mapa::FIN_MEMORIA_BAJA_MAXIMO);
        let alto = total - bajo;
        let mut tramos = Vec::new();
        tramos.push(Tramo { inicio: 0, largo: mapa::INICIO_VIDEO, desplazamiento: 0 });
        tramos.push(Tramo { inicio: mapa::INICIO_ROM, largo: bajo - mapa::INICIO_ROM, desplazamiento: mapa::INICIO_ROM });
        if alto > 0 {
            tramos.push(Tramo { inicio: mapa::CUATRO_GIB, largo: alto, desplazamiento: bajo });
        }
        let tamano = usize::try_from(total).map_err(|_| ("memoria del invitado", Error::FueraDeRango))?;
        let memoria = Memoria::crear(total).map_err(|e| ("MemoriaCrear(memoria del invitado)", e))?;
        let base = nv::memoria::mapear(&memoria, 0, tamano, mapeo::LEER | mapeo::ESCRIBIR)
            .map_err(|e| ("EspacioMapear(memoria del invitado)", e))?;
        let ram = Ram { _memoria: memoria, base, tamano, tramos };
        for t in &ram.tramos {
            maquina
                .mapear(&ram._memoria, t.desplazamiento, t.inicio, t.largo, mapeo::LEER | mapeo::ESCRIBIR | mapeo::EJECUTAR)
                .map_err(|e| ("MaquinaMapear(memoria del invitado)", e))?;
        }
        Ok(ram)
    }

    pub fn tramos(&self) -> &[Tramo] {
        &self.tramos
    }

    /// Fin de la memoria por debajo de 4 GiB.
    pub fn fin_bajo(&self) -> u64 {
        self.tramos.iter().filter(|t| t.inicio < mapa::CUATRO_GIB).map(|t| t.inicio + t.largo).max().unwrap_or(0)
    }

    pub fn contiene(&self, direccion: u64) -> bool {
        self.tramo(direccion).is_some()
    }

    fn tramo(&self, direccion: u64) -> Option<&Tramo> {
        self.tramos.iter().find(|t| direccion >= t.inicio && direccion - t.inicio < t.largo)
    }

    /// Puntero a `largo` bytes seguidos de un mismo tramo.
    fn puntero(&self, direccion: u64, largo: u64) -> Result<*mut u8, FueraDeMemoria> {
        let fuera = FueraDeMemoria { direccion, largo };
        let t = self.tramo(direccion).ok_or(fuera)?;
        let dentro = direccion - t.inicio;
        if largo > t.largo - dentro {
            return Err(fuera);
        }
        Ok((self.base + (t.desplazamiento + dentro) as usize) as *mut u8)
    }

    /// Recorre `[direccion, direccion + largo)` por tramos.
    fn por_tramos(&self, direccion: u64, largo: usize, mut f: impl FnMut(*mut u8, usize, usize)) -> Result<(), FueraDeMemoria> {
        let fuera = FueraDeMemoria { direccion, largo: largo as u64 };
        let mut hecho = 0usize;
        while hecho < largo {
            let d = direccion.checked_add(hecho as u64).ok_or(fuera)?;
            let t = self.tramo(d).ok_or(fuera)?;
            let parte = ((t.largo - (d - t.inicio)).min((largo - hecho) as u64)) as usize;
            f(self.puntero(d, parte as u64)?, hecho, parte);
            hecho += parte;
        }
        Ok(())
    }

    pub fn leer_u32(&self, direccion: u64) -> Result<u32, FueraDeMemoria> {
        let mut b = [0u8; 4];
        self.leer(direccion, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    pub fn leer_u64(&self, direccion: u64) -> Result<u64, FueraDeMemoria> {
        let mut b = [0u8; 8];
        self.leer(direccion, &mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    /// `O` atómico en una entrada de tabla de páginas (bits de accedida y
    /// sucia, que otro procesador del invitado puede estar cambiando).
    pub fn marcar(&self, direccion: u64, bits: u64, ancha: bool) -> Result<(), FueraDeMemoria> {
        let largo = if ancha { 8 } else { 4 };
        let p = self.puntero(direccion, largo)?;
        if direccion % largo != 0 {
            return Err(FueraDeMemoria { direccion, largo });
        }
        // SEGURIDAD: puntero alineado a su tamaño dentro del mapeo, que vive
        // tanto como `self`; el invitado solo lo cambia con accesos atómicos
        // del hardware.
        unsafe {
            if ancha {
                AtomicU64::from_ptr(p.cast()).fetch_or(bits, Ordering::AcqRel);
            } else {
                AtomicU32::from_ptr(p.cast()).fetch_or(bits as u32, Ordering::AcqRel);
            }
        }
        Ok(())
    }

    /// Pone en cero un rango (BSS de la imagen).
    pub fn borrar(&self, direccion: u64, largo: u64) -> Result<(), FueraDeMemoria> {
        let largo = usize::try_from(largo).map_err(|_| FueraDeMemoria { direccion, largo })?;
        if largo > self.tamano {
            return Err(FueraDeMemoria { direccion, largo: largo as u64 });
        }
        // SEGURIDAD: `por_tramos` entrega rangos dentro del mapeo.
        self.por_tramos(direccion, largo, |p, _, n| unsafe { p.write_bytes(0, n) })
    }
}

impl Drop for Ram {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es de este valor; los punteros que entrega no
        // salen de sus métodos.
        let _ = unsafe { nv::memoria::desmapear(self.base, self.tamano) };
    }
}

impl MemoriaInvitado for Ram {
    fn leer(&self, direccion: u64, destino: &mut [u8]) -> Result<(), FueraDeMemoria> {
        let largo = destino.len();
        let d = destino.as_mut_ptr();
        // SEGURIDAD: `por_tramos` entrega rangos dentro del mapeo; el destino
        // es del monitor y no se traslapa con la memoria del invitado.
        self.por_tramos(direccion, largo, |p, hecho, n| unsafe { core::ptr::copy_nonoverlapping(p, d.add(hecho), n) })
    }

    fn escribir(&self, direccion: u64, origen: &[u8]) -> Result<(), FueraDeMemoria> {
        let o = origen.as_ptr();
        // SEGURIDAD: como en `leer`.
        self.por_tramos(direccion, origen.len(), |p, hecho, n| unsafe { core::ptr::copy_nonoverlapping(o.add(hecho), p, n) })
    }

    fn leer_u16_adquirir(&self, direccion: u64) -> Result<u16, FueraDeMemoria> {
        let p = self.puntero(direccion, 2)?;
        if direccion % 2 != 0 {
            return Err(FueraDeMemoria { direccion, largo: 2 });
        }
        // SEGURIDAD: puntero alineado a 2 dentro del mapeo.
        Ok(unsafe { AtomicU16::from_ptr(p.cast()).load(Ordering::Acquire) })
    }

    fn escribir_u16_liberar(&self, direccion: u64, valor: u16) -> Result<(), FueraDeMemoria> {
        let p = self.puntero(direccion, 2)?;
        if direccion % 2 != 0 {
            return Err(FueraDeMemoria { direccion, largo: 2 });
        }
        // SEGURIDAD: puntero alineado a 2 dentro del mapeo.
        unsafe { AtomicU16::from_ptr(p.cast()).store(valor, Ordering::Release) };
        Ok(())
    }

    fn barrera(&self) {
        fence(Ordering::SeqCst);
    }
}
