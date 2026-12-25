//! Programación de MSI y MSI-X.
//!
//! Un mensaje es una escritura del aparato en `0xFEEx_xxxx`. Sin remapeo, la
//! dirección lleva el APIC de destino y el dato el vector (entrega fija, por
//! flanco). Con remapeo, la dirección es la base y el dato es el índice en la
//! tabla de remapeo del aparato.
//!
//! La tabla MSI-X vive en un BAR del aparato: el núcleo la mapea sin caché
//! mientras el modo MSI-X está en uso.

use core::ptr::{read_volatile, write_volatile};

use comun::llamadas::{Cache, Error};

use super::pci::{Direccion, Funcion, TipoBar};
use crate::memoria::{DirFisica, DirVirtual, zona_nucleo};

pub const DIRECCION_BASE: u32 = 0xFEE0_0000;

/// Control de MSI (desplazamiento 2 de la capacidad).
mod control_msi {
    pub const HABILITADO: u16 = 1 << 0;
    /// Bits 6:4: mensajes habilitados (log2).
    pub const HABILITADOS_DESPLAZAMIENTO: u16 = 4;
    pub const HABILITADOS_MASCARA: u16 = 0b111 << 4;
}

/// Control de MSI-X (desplazamiento 2 de la capacidad).
mod control_msix {
    pub const MASCARA_FUNCION: u16 = 1 << 14;
    pub const HABILITADO: u16 = 1 << 15;
}

/// Bit de máscara del control de una entrada MSI-X.
const ENTRADA_ENMASCARADA: u32 = 1 << 0;

/// Dirección y dato de un mensaje.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mensaje {
    pub direccion: u64,
    pub dato: u32,
}

impl Mensaje {
    /// Mensaje sin remapeo: al `vector` del APIC `destino` (modo físico).
    pub fn directo(destino: u32, vector: u8) -> Mensaje {
        Mensaje { direccion: u64::from(DIRECCION_BASE | ((destino & 0xFF) << 12)), dato: u32::from(vector) }
    }

    /// Mensaje remapeado: entrada `indice` de la tabla del aparato.
    pub fn remapeado(indice: u16) -> Mensaje {
        Mensaje { direccion: u64::from(DIRECCION_BASE), dato: u32::from(indice) }
    }
}

// --- MSI --------------------------------------------------------------------------------

/// Escribe dirección y dato en la capacidad MSI que está en `o`.
pub fn msi_escribir(d: Direccion, o: u16, es_64: bool, m: Mensaje) {
    use super::ecam;
    ecam::escribir32(d, o + 4, m.direccion as u32);
    if es_64 {
        ecam::escribir32(d, o + 8, (m.direccion >> 32) as u32);
        ecam::escribir16(d, o + 0xC, m.dato as u16);
    } else {
        ecam::escribir16(d, o + 8, m.dato as u16);
    }
}

/// Prende MSI con 2^`log2` mensajes, o lo apaga.
pub fn msi_habilitar(f: &Funcion, habilitar: bool, log2: u8) {
    let Some(o) = f.caps.msi else {
        return;
    };
    if habilitar {
        let campo = (u16::from(log2.min(5)) << control_msi::HABILITADOS_DESPLAZAMIENTO) & control_msi::HABILITADOS_MASCARA;
        f.modificar16(o + 2, control_msi::HABILITADOS_MASCARA | control_msi::HABILITADO, campo | control_msi::HABILITADO);
    } else {
        f.modificar16(o + 2, control_msi::HABILITADO, 0);
    }
}

/// Enmascara o desenmascara el mensaje MSI `indice` si la capacidad tiene
/// máscara por vector. Devuelve `false` si no la tiene.
pub fn msi_enmascarar(f: &Funcion, indice: u16, enmascarar: bool) -> bool {
    let Some(o) = f.caps.msi else {
        return false;
    };
    if !f.caps.msi_mascara || indice >= 32 {
        return false;
    }
    let registro = o + if f.caps.msi_64 { 0x10 } else { 0xC };
    let _acceso = f.acceso.lock();
    let actual = f.leer32(registro);
    let bit = 1u32 << indice;
    f.escribir32(registro, if enmascarar { actual | bit } else { actual & !bit });
    true
}

// --- MSI-X ------------------------------------------------------------------------------

/// Tabla MSI-X mapeada.
pub struct TablaMsix {
    virtual_: u64,
    largo: u64,
    entradas: u16,
}

impl TablaMsix {
    /// Mapea la tabla MSI-X de la función.
    pub fn mapear(f: &Funcion) -> Result<TablaMsix, Error> {
        if f.caps.msix.is_none() {
            return Err(Error::NoSoportado);
        }
        let (bir, desplazamiento) = f.caps.msix_tabla;
        let bars = f.bars();
        let bar = bars.get(usize::from(bir)).ok_or(Error::FormatoInvalido)?;
        if !bar.es_memoria() || !bar.asignado() || !matches!(bar.tipo, TipoBar::Memoria32 | TipoBar::Memoria64) {
            crate::error!("pci: {}: la tabla MSI-X está en el BAR{}, que no es de memoria o no tiene dirección", f.direccion, bir);
            return Err(Error::EstadoIncorrecto);
        }
        let entradas = f.caps.msix_vectores;
        let largo = u64::from(entradas) * 16;
        if u64::from(desplazamiento) + largo > bar.tamano {
            crate::error!("pci: {}: la tabla MSI-X no cabe en el BAR{}", f.direccion, bir);
            return Err(Error::FormatoInvalido);
        }
        let v = zona_nucleo::mapear_mmio(DirFisica(bar.direccion + u64::from(desplazamiento)), largo, Cache::SinCache)?;
        Ok(TablaMsix { virtual_: v.0, largo, entradas })
    }

    fn palabra(&self, indice: u16, palabra: u64) -> Result<*mut u32, Error> {
        if indice >= self.entradas {
            return Err(Error::FueraDeRango);
        }
        Ok((self.virtual_ + u64::from(indice) * 16 + palabra * 4) as *mut u32)
    }

    /// Programa la entrada `indice` (enmascarada mientras se escribe; queda
    /// enmascarada: hay que llamar a `enmascarar(indice, false)`).
    pub fn escribir(&self, indice: u16, m: Mensaje) -> Result<(), Error> {
        self.enmascarar(indice, true)?;
        let direccion_baja = self.palabra(indice, 0)?;
        let direccion_alta = self.palabra(indice, 1)?;
        let dato = self.palabra(indice, 2)?;
        // SEGURIDAD: las tres palabras están dentro de la tabla mapeada sin
        // caché (índice comprobado por `palabra`) y alineadas a 4.
        unsafe {
            write_volatile(direccion_baja, m.direccion as u32);
            write_volatile(direccion_alta, (m.direccion >> 32) as u32);
            write_volatile(dato, m.dato);
        }
        Ok(())
    }

    pub fn enmascarar(&self, indice: u16, enmascarar: bool) -> Result<(), Error> {
        let p = self.palabra(indice, 3)?;
        // SEGURIDAD: como en `escribir`; la palabra de control de la entrada.
        unsafe {
            let actual = read_volatile(p);
            let nuevo = if enmascarar { actual | ENTRADA_ENMASCARADA } else { actual & !ENTRADA_ENMASCARADA };
            write_volatile(p, nuevo);
            // La lectura de vuelta asegura que la escritura llegó al aparato.
            let _ = read_volatile(p);
        }
        Ok(())
    }

    /// Enmascara todas las entradas.
    pub fn enmascarar_todas(&self) {
        for i in 0..self.entradas {
            let _ = self.enmascarar(i, true);
        }
    }
}

impl Drop for TablaMsix {
    fn drop(&mut self) {
        if let Err(e) = zona_nucleo::desmapear(DirVirtual(self.virtual_), self.largo) {
            crate::error!("pci: no se pudo desmapear una tabla MSI-X: {:?}", e);
        }
    }
}

/// Prende o apaga MSI-X. Al prenderlo deja la máscara de función puesta
/// hasta que `msix_mascara_funcion(false)`.
pub fn msix_habilitar(f: &Funcion, habilitar: bool) {
    let Some(o) = f.caps.msix else {
        return;
    };
    if habilitar {
        f.modificar16(o + 2, 0, control_msix::HABILITADO | control_msix::MASCARA_FUNCION);
    } else {
        f.modificar16(o + 2, control_msix::HABILITADO, control_msix::MASCARA_FUNCION);
    }
}

/// Pone o quita la máscara de función de MSI-X.
pub fn msix_mascara_funcion(f: &Funcion, enmascarar: bool) {
    if let Some(o) = f.caps.msix {
        if enmascarar {
            f.modificar16(o + 2, 0, control_msix::MASCARA_FUNCION);
        } else {
            f.modificar16(o + 2, control_msix::MASCARA_FUNCION, 0);
        }
    }
}
