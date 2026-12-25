//! Remapeo de interrupciones (especificación, 5.1 y 9.9).
//!
//! Cada unidad tiene una sola tabla de 65 536 entradas de 16 bytes para todo lo
//! que pasa por ella. Un mensaje ya no lleva vector ni destino: lleva el índice
//! de una entrada, que dice qué vector y qué CPU lo recibe y qué identificador
//! puede usarla. El aparato solo dispara lo que el núcleo puso para él.
//!
//! Entrada: bit 0 presente, bits 7:5 entrega (0 fija), bit 4 disparo por
//! nivel, bit 2 modo de destino (0 físico), bits 23:16 vector, bits 63:32
//! destino (con x2APIC los 32 bits; sin él, en 47:40), bits 79:64
//! identificador, bits 83:82 qué se comprueba de él.
//!
//! Las líneas de los IOAPIC usan un tramo por IOAPIC, una entrada por línea,
//! puesto a nombre del identificador que da la DMAR. El HPET entrega por su
//! línea del IOAPIC; sus mensajes directos quedan cerrados (nadie los usa).

use alloc::vec::Vec;
use core::ptr::read_volatile;
use core::sync::atomic::{AtomicBool, Ordering};

use comun::llamadas::Error;

use super::super::super::msi::{DIRECCION_BASE, Mensaje};
use super::super::super::pci::Funcion;
use super::super::pagina_en_cero;
use super::cola::Orden;
use super::contexto::escribir_128;
use super::registros::{self as r, mando};
use super::unidad::Unidad;
use crate::cpu::ioapic::LineaRemapeada;
use crate::memoria::{DirFisica, fisica_a_virtual};
use crate::sinc::Candado;

/// 65 536 entradas de 16 bytes: 1 MiB = 2^8 páginas; campo S = 15.
const ORDEN_TABLA: u32 = 8;
const ENTRADAS: usize = 1 << 16;
const CODIGO_LARGO: u64 = 15;

const PRESENTE: u64 = 1 << 0;
const NIVEL: u64 = 1 << 4;
/// Comprobar el identificador entero, o solo que su bus esté en un rango.
const COMPROBAR_ID: u64 = 0b01 << 18;
const COMPROBAR_BUS: u64 = 0b10 << 18;

/// Los destinos llevan 32 bits (x2APIC).
pub(super) static DESTINOS_32: AtomicBool = AtomicBool::new(false);

pub(super) struct TablaRemapeo {
    fisica: DirFisica,
    /// Entradas repartidas (bit por entrada).
    usadas: Candado<Vec<u64>>,
}

impl TablaRemapeo {
    pub fn nueva() -> Result<TablaRemapeo, Error> {
        let mut usadas = Vec::new();
        usadas.try_reserve_exact(ENTRADAS / 64).map_err(|_| Error::SinMemoria)?;
        usadas.resize(ENTRADAS / 64, 0u64);
        Ok(TablaRemapeo { fisica: pagina_en_cero(ORDEN_TABLA)?, usadas: Candado::new(usadas) })
    }

    fn tomar(&self, cantidad: u16) -> Result<u16, Error> {
        let mut usadas = self.usadas.lock();
        let mut seguidas = 0;
        for i in 0..ENTRADAS {
            seguidas = if usadas[i / 64] & (1 << (i % 64)) == 0 { seguidas + 1 } else { 0 };
            if seguidas == usize::from(cantidad) {
                let base = i + 1 - seguidas;
                for k in base..=i {
                    usadas[k / 64] |= 1 << (k % 64);
                }
                return Ok(base as u16);
            }
        }
        Err(Error::SinRecursos)
    }

    fn soltar(&self, base: u16, cantidad: u16) {
        let mut usadas = self.usadas.lock();
        for k in usize::from(base)..usize::from(base) + usize::from(cantidad) {
            usadas[k / 64] &= !(1 << (k % 64));
        }
    }
}

impl Unidad {
    /// Da la tabla de remapeo a la unidad (apagada) y la enciende. Las
    /// interrupciones de formato compatible quedan cerradas.
    pub(super) fn encender_remapeo(&self) -> Result<(), Error> {
        let t = self.remapeo.intentar_obtener().ok_or(Error::EstadoIncorrecto)?;
        self.sincronizar(fisica_a_virtual(t.fisica) as u64, crate::memoria::PAGINA << ORDEN_TABLA);
        let x2 = if DESTINOS_32.load(Ordering::Relaxed) { r::REMAPEO_X2APIC } else { 0 };
        self.escribir64(r::REMAPEO, t.fisica.0 | x2 | CODIGO_LARGO);
        self.mandar(mando::PONER_REMAPEO, true, "poner la tabla de remapeo")?;
        self.invalidar(&[Orden::RemapeoTodo])?;
        self.mandar(mando::REMAPEAR, true, "encender el remapeo de interrupciones")
    }
}

/// Entradas seguidas de la tabla de una unidad, a nombre de un identificador.
/// Al soltarse las cierra; si la unidad no confirma, no se reutilizan.
pub struct TramoInterrupciones {
    unidad: &'static Unidad,
    base: u16,
    cantidad: u16,
    /// Bits 127:64 de cada entrada: qué identificador puede usarla.
    quien: u64,
}

impl TramoInterrupciones {
    /// Entradas para los mensajes de la función `f`.
    pub fn nuevo(f: &Funcion, cantidad: u16) -> Result<TramoInterrupciones, Error> {
        let u = f.unidad_iommu.and_then(super::unidad).ok_or(Error::NoSoportado)?;
        let propio = f.direccion.id_aparato();
        let alias = f.id_solicitante;
        // Detrás de un puente PCIe a PCI los mensajes pueden llegar con el
        // identificador del aparato o con el del puente (bus secundario,
        // aparato 0): se comprueba el bus. Detrás de uno convencional llegan
        // con el del puente.
        let quien = if alias == propio {
            COMPROBAR_ID | u64::from(propio)
        } else if alias & 0xFF == 0 {
            let (a, b) = (propio >> 8, alias >> 8);
            COMPROBAR_BUS | u64::from(a.min(b) << 8 | a.max(b))
        } else {
            COMPROBAR_ID | u64::from(alias)
        };
        TramoInterrupciones::de_unidad(u, quien, cantidad)
    }

    /// Entradas para el IOAPIC que la DMAR conoce como `id`.
    pub(super) fn de_ioapic(u: &'static Unidad, id: u16, lineas: u16) -> Result<TramoInterrupciones, Error> {
        TramoInterrupciones::de_unidad(u, COMPROBAR_ID | u64::from(id), lineas)
    }

    fn de_unidad(unidad: &'static Unidad, quien: u64, cantidad: u16) -> Result<TramoInterrupciones, Error> {
        let cantidad = cantidad.max(1);
        let base = unidad.remapeo.intentar_obtener().ok_or(Error::NoSoportado)?.tomar(cantidad)?;
        Ok(TramoInterrupciones { unidad, base, cantidad, quien })
    }

    fn escribir(&self, indice: u16, bajo: u64, alto: u64) -> Result<(), Error> {
        let t = self.unidad.remapeo.intentar_obtener().ok_or(Error::Interno)?;
        if indice >= self.cantidad {
            return Err(Error::FueraDeRango);
        }
        let p = (fisica_a_virtual(t.fisica) as u64 + 16 * u64::from(self.base + indice)) as *mut u64;
        // SEGURIDAD: la entrada es de este tramo (índice comprobado), dentro de
        // la tabla propia de la unidad en el mapa directo, alineada a 16.
        unsafe { escribir_128(p, bajo, alto) };
        self.unidad.sincronizar(p as u64, 16);
        Ok(())
    }

    /// Dirige la entrada `indice` al `vector` del APIC `destino`, por flanco.
    pub fn fijar(&self, indice: u16, vector: u8, destino: u32) -> Result<(), Error> {
        self.fijar_con(indice, vector, destino, false)
    }

    fn fijar_con(&self, indice: u16, vector: u8, destino: u32, nivel: bool) -> Result<(), Error> {
        let destino = if DESTINOS_32.load(Ordering::Relaxed) {
            u64::from(destino) << 32
        } else {
            u64::from(u8::try_from(destino).map_err(|_| Error::FueraDeRango)?) << 40
        };
        let bajo = PRESENTE | if nivel { NIVEL } else { 0 } | u64::from(vector) << 16 | destino;
        self.escribir(indice, bajo, self.quien)
    }

    pub fn limpiar(&self, indice: u16) -> Result<(), Error> {
        self.escribir(indice, 0, 0)
    }

    /// Mensaje que usa la entrada `indice`: dirección con el índice (bits 14:0
    /// en 19:5 y bit 15 en 2), formato remapeable (bit 4) y suma del dato al
    /// índice (bit 3), que es como un aparato con varios MSI elige la suya.
    pub fn mensaje(&self, indice: u16) -> Mensaje {
        let n = u32::from(self.base.wrapping_add(indice));
        Mensaje { direccion: u64::from(DIRECCION_BASE | (n & 0x7FFF) << 5 | 1 << 4 | 1 << 3 | (n >> 15) << 2), dato: 0 }
    }

    /// Olvida en la unidad lo guardado de estas entradas y espera a que
    /// lleguen las interrupciones que ya había tomado.
    pub fn invalidar(&self) -> Result<(), Error> {
        let ultimo = self.base + (self.cantidad - 1);
        let orden = (u16::BITS - (self.base ^ ultimo).leading_zeros()) as u8;
        // La unidad dice hasta qué tamaño admite por índice (MHMV).
        if u64::from(orden) > (self.unidad.ecap >> 20) & 0xF {
            return self.unidad.invalidar(&[Orden::RemapeoTodo]);
        }
        let indice = (u32::from(self.base) & !((1 << orden) - 1)) as u16;
        self.unidad.invalidar(&[Orden::Remapeo { indice, orden }])
    }

    /// Cierra todas las entradas: después nadie puede dispararlas.
    pub fn cerrar(&self) -> Result<(), Error> {
        for i in 0..self.cantidad {
            self.limpiar(i)?;
        }
        self.invalidar()
    }

    /// Apunta la línea `pin` de un IOAPIC y devuelve cómo programarla. El
    /// vector va también en la entrada del IOAPIC: lo compara con el EOI.
    pub(super) fn linea(&self, pin: u16, vector: u8, destino: u32, nivel: bool) -> Result<LineaRemapeada, Error> {
        self.fijar_con(pin, vector, destino, nivel)?;
        self.invalidar()?;
        let n = u32::from(self.base + pin);
        Ok(LineaRemapeada { bajo: (n >> 15) << 11, alto: (n & 0x7FFF) << 17 | 1 << 16 })
    }

    /// Cuántas entradas están abiertas.
    pub(super) fn abiertas(&self) -> usize {
        let Some(t) = self.unidad.remapeo.intentar_obtener() else {
            return 0;
        };
        (0..self.cantidad)
            .filter(|i| {
                let p = (fisica_a_virtual(t.fisica) as u64 + 16 * u64::from(self.base + i)) as *const u64;
                // SEGURIDAD: como en `escribir`.
                unsafe { read_volatile(p) & PRESENTE != 0 }
            })
            .count()
    }
}

impl Drop for TramoInterrupciones {
    fn drop(&mut self) {
        // Lo normal es que ya esté cerrado (`quitar_interrupciones`).
        if self.abiertas() != 0
            && let Err(e) = self.cerrar()
        {
            crate::error!(
                "iommu: no se confirmó el cierre de {} entradas de remapeo desde {} en la unidad {} ({:?}); no se reutilizan",
                self.cantidad,
                self.base,
                self.unidad.indice + 1,
                e
            );
            return;
        }
        if let Some(t) = self.unidad.remapeo.intentar_obtener() {
            t.soltar(self.base, self.cantidad);
        }
    }
}
