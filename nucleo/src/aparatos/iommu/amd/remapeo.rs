//! Tablas de remapeo de interrupciones (una por aparato).
//!
//! Con el remapeo, el dato de un mensaje MSI o MSI-X ya no es el vector: es
//! el índice de una entrada de esta tabla, que dice qué vector y qué CPU
//! recibe la interrupción. El aparato solo puede disparar lo que el núcleo
//! puso en su tabla; una entrada sin habilitar se descarta y queda en el
//! registro de eventos de la IOMMU.
//!
//! Formato de 32 bits por entrada: bit 0 habilitada, bits 4:2 tipo (0 = fijo),
//! bit 6 modo de destino (0 = físico), bits 15:8 destino (APIC ID), bits
//! 23:16 vector.

use core::ptr::write_volatile;

use comun::llamadas::Error;

use super::{pagina_en_cero, sincronizar};
use crate::memoria::{DirFisica, PAGINA, fisica, fisica_a_virtual};

const HABILITADA: u32 = 1 << 0;

/// Tabla de remapeo de un aparato.
pub struct TablaInterrupciones {
    fisica: DirFisica,
    orden: u32,
    /// 2^`codigo` entradas.
    codigo: u8,
}

impl TablaInterrupciones {
    /// Tabla con al menos `entradas` entradas (como mucho 2048), en cero.
    pub fn nueva(entradas: u16) -> Result<TablaInterrupciones, Error> {
        let entradas = entradas.clamp(1, 2048);
        let codigo = entradas.next_power_of_two().trailing_zeros() as u8;
        let bytes = 4u64 << codigo;
        let orden = if bytes > PAGINA { 1 } else { 0 };
        let fisica = pagina_en_cero(orden)?;
        sincronizar(fisica_a_virtual(fisica) as u64, PAGINA << orden);
        Ok(TablaInterrupciones { fisica, orden, codigo })
    }

    pub fn fisica(&self) -> DirFisica {
        self.fisica
    }

    /// Código de largo para la DTE (`IntTabLen`).
    pub fn codigo(&self) -> u8 {
        self.codigo
    }

    pub fn entradas(&self) -> u16 {
        1 << self.codigo
    }

    fn escribir(&self, indice: u16, valor: u32) -> Result<(), Error> {
        if indice >= self.entradas() {
            return Err(Error::FueraDeRango);
        }
        let p = (fisica_a_virtual(self.fisica) as u64 + 4 * u64::from(indice)) as *mut u32;
        // SEGURIDAD: la entrada está dentro de las páginas propias de la tabla
        // (índice comprobado), en el mapa directo y alineada a 4; la unidad
        // lee 32 bits de una vez.
        unsafe { write_volatile(p, valor) };
        sincronizar(p as u64, 4);
        Ok(())
    }

    /// Dirige la entrada `indice` al `vector` del APIC `destino`.
    pub fn fijar(&self, indice: u16, vector: u8, destino: u32) -> Result<(), Error> {
        let destino = u8::try_from(destino).map_err(|_| Error::FueraDeRango)?;
        self.escribir(indice, HABILITADA | (u32::from(destino) << 8) | (u32::from(vector) << 16))
    }

    /// Deshabilita la entrada `indice`.
    pub fn limpiar(&self, indice: u16) -> Result<(), Error> {
        self.escribir(indice, 0)
    }
}

impl Drop for TablaInterrupciones {
    /// Solo se suelta después de sacarla de la DTE e invalidarla.
    fn drop(&mut self) {
        fisica::liberar(self.fisica, self.orden);
    }
}
