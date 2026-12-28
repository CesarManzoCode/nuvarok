//! El lado propio de un anillo compartido de Xen: una página con los índices de
//! pedidos y respuestas y una cantidad de entradas (potencia de dos) que se usan
//! para los dos. Declaración: `docs/declaraciones/xen-anillo.md`.

#![no_std]

use core::sync::atomic::{AtomicU32, Ordering, fence};

use controlador::Fallo;

const PEDIDOS: usize = 0;
const EVENTO_DE_PEDIDOS: usize = 4;
const RESPUESTAS: usize = 8;
const EVENTO_DE_RESPUESTAS: usize = 12;
const PRIMERA: usize = 64;

pub struct Anillo {
    base: usize,
    paso: usize,
    entradas: u32,
    /// Pedidos puestos, publicados o no.
    pub puestos: u32,
    /// Respuestas consumidas.
    pub vistas: u32,
}

impl Anillo {
    /// Deja la página vacía. `paso` es el largo de una entrada y `entradas`,
    /// una potencia de dos, cuántas hay.
    ///
    /// # Seguridad
    /// `base` son 4096 bytes mapeados para leer y escribir mientras exista, y
    /// `64 + entradas * paso` cabe en ellos.
    pub unsafe fn nuevo(base: usize, paso: usize, entradas: u32) -> Anillo {
        // SEGURIDAD: la página entera es propia y nadie más la ve todavía.
        unsafe { core::ptr::write_bytes(base as *mut u8, 0, 4096) };
        let a = Anillo { base, paso, entradas, puestos: 0, vistas: 0 };
        a.indice(EVENTO_DE_PEDIDOS).store(1, Ordering::Relaxed);
        a.indice(EVENTO_DE_RESPUESTAS).store(1, Ordering::Release);
        a
    }

    fn indice(&self, d: usize) -> &AtomicU32 {
        // SEGURIDAD: dentro de la página y alineado; lo comparte el dorso.
        unsafe { AtomicU32::from_ptr((self.base + d) as *mut u32) }
    }

    fn entrada(&self, i: u32) -> usize {
        self.base + PRIMERA + (i % self.entradas) as usize * self.paso
    }

    /// Entradas donde todavía se puede poner un pedido.
    pub fn libres(&self) -> u32 {
        self.entradas.saturating_sub(self.puestos.wrapping_sub(self.vistas))
    }

    pub fn poner(&mut self, pedido: &[u8]) {
        let largo = pedido.len().min(self.paso);
        // SEGURIDAD: dentro de la entrada; `pedido` es memoria propia.
        unsafe { core::ptr::copy_nonoverlapping(pedido.as_ptr(), self.entrada(self.puestos) as *mut u8, largo) };
        self.puestos = self.puestos.wrapping_add(1);
    }

    /// Publica lo puesto; `true` si hay que avisarle al dorso.
    pub fn publicar(&mut self) -> bool {
        let antes = self.indice(PEDIDOS).load(Ordering::Relaxed);
        if antes == self.puestos {
            return false;
        }
        self.indice(PEDIDOS).store(self.puestos, Ordering::Release);
        fence(Ordering::SeqCst);
        let evento = self.indice(EVENTO_DE_PEDIDOS).load(Ordering::Acquire);
        self.puestos.wrapping_sub(evento) < self.puestos.wrapping_sub(antes)
    }

    /// Respuestas sin consumir.
    pub fn pendientes(&self) -> Result<u32, Fallo> {
        let n = self.indice(RESPUESTAS).load(Ordering::Acquire).wrapping_sub(self.vistas);
        if n > self.puestos.wrapping_sub(self.vistas) {
            return Err(Fallo::protocolo("el dorso de Xen contestó pedidos que no se hicieron"));
        }
        Ok(n)
    }

    /// La siguiente respuesta. Solo tras ver que hay pendientes.
    pub fn sacar<const N: usize>(&mut self) -> [u8; N] {
        let mut r = [0u8; N];
        let largo = r.len().min(self.paso);
        // SEGURIDAD: dentro de la entrada; se copia antes de mirarla.
        unsafe { core::ptr::copy_nonoverlapping(self.entrada(self.vistas) as *const u8, r.as_mut_ptr(), largo) };
        self.vistas = self.vistas.wrapping_add(1);
        r
    }

    /// Pide el aviso cuando haya `cuantas` respuestas más; `true` si ya las hay.
    pub fn esperar(&mut self, cuantas: u32) -> bool {
        self.indice(EVENTO_DE_RESPUESTAS).store(self.vistas.wrapping_add(cuantas), Ordering::Release);
        fence(Ordering::SeqCst);
        self.indice(RESPUESTAS).load(Ordering::Acquire).wrapping_sub(self.vistas) >= cuantas
    }
}
