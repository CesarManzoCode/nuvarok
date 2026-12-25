//! Anillos de TRB: de órdenes y de transferencias (el programa produce, el
//! controlador consume) y de eventos (el controlador produce, el programa
//! consume). Cada TRB mide 16 bytes y su bit 0 es el bit de ciclo.

use core::sync::atomic::{Ordering, fence};

use super::regs::trb;
use crate::dma::{Bloque, PoolDma};
use crate::error::R;

/// Bytes de un TRB.
pub const TRB_BYTES: usize = 16;

/// Un TRB.
#[derive(Clone, Copy, Debug, Default)]
pub struct Trb {
    pub parametro: u64,
    pub estado: u32,
    pub control: u32,
}

impl Trb {
    pub fn tipo(&self) -> u32 {
        (self.control >> 10) & 0x3f
    }

    /// Código de finalización de un evento.
    pub fn codigo(&self) -> u8 {
        (self.estado >> 24) as u8
    }

    /// Ranura de un evento.
    pub fn ranura(&self) -> u8 {
        (self.control >> 24) as u8
    }

    /// Endpoint (DCI) de un evento de transferencia.
    pub fn endpoint(&self) -> u8 {
        ((self.control >> 16) & 0x1f) as u8
    }

    /// Bytes que faltaron por transferir en un evento de transferencia.
    pub fn residuo(&self) -> u32 {
        self.estado & 0xff_ffff
    }
}

fn escribir_trb(base: usize, indice: usize, t: &Trb) {
    let p = (base + indice * TRB_BYTES) as *mut u32;
    // SEGURIDAD: `indice` está dentro del anillo (lo comprueba quien llama), la
    // memoria es DMA propia y está alineada a 16; se escribe volátil porque el
    // controlador la lee. El control va al final: es el que, con su bit de
    // ciclo, vuelve válido el TRB.
    unsafe {
        core::ptr::write_volatile(p.cast::<u64>(), t.parametro);
        core::ptr::write_volatile(p.add(2), t.estado);
    }
    fence(Ordering::Release);
    // SEGURIDAD: igual que arriba.
    unsafe { core::ptr::write_volatile(p.add(3), t.control) };
}

fn leer_trb(base: usize, indice: usize) -> Trb {
    let p = (base + indice * TRB_BYTES) as *const u32;
    // SEGURIDAD: `indice` está dentro del anillo; memoria DMA propia alineada a
    // 16; el controlador la escribe, así que se lee volátil.
    unsafe {
        let control = core::ptr::read_volatile(p.add(3));
        fence(Ordering::Acquire);
        Trb {
            parametro: core::ptr::read_volatile(p.cast::<u64>()),
            estado: core::ptr::read_volatile(p.add(2)),
            control,
        }
    }
}

/// Anillo de órdenes o de transferencias: un solo segmento que termina en un
/// TRB de enlace que vuelve al comienzo.
#[derive(Debug)]
pub struct Anillo {
    pub bloque: Bloque,
    /// TRB en total, con el de enlace.
    pub n: usize,
    /// Posición donde se escribe el siguiente TRB.
    pub enq: usize,
    /// Ciclo con el que se escribe (0 o 1).
    pub ciclo: u32,
    /// Bits de más del TRB de enlace.
    enlace: u32,
}

impl Anillo {
    /// Un anillo de `n` TRB (potencia de dos, de 16 a 1024).
    pub fn nuevo(pool: &mut PoolDma, n: usize) -> R<Anillo> {
        let bytes = n * TRB_BYTES;
        let bloque = pool.reservar(bytes, bytes.max(64))?;
        let enlace = Trb {
            parametro: bloque.bus,
            estado: 0,
            control: trb::tipo(trb::ENLACE) | trb::ALTERNAR,
        };
        escribir_trb(bloque.virt, n - 1, &enlace);
        Ok(Anillo { bloque, n, enq: 0, ciclo: 1, enlace: 0 })
    }

    /// El enlace lleva el bit de encadenar (`Rareza::EnlaceEncadenado`).
    pub fn encadenar_enlace(&mut self) {
        self.enlace = trb::ENCADENAR;
    }

    /// Dirección de bus de la posición `indice`.
    pub fn bus_de(&self, indice: usize) -> u64 {
        self.bloque.bus + (indice * TRB_BYTES) as u64
    }

    /// Posición del TRB al que apunta una dirección de bus, si es de este anillo.
    pub fn indice_de(&self, bus: u64) -> Option<usize> {
        let desde = bus.checked_sub(self.bloque.bus)? as usize;
        if desde % TRB_BYTES != 0 || desde / TRB_BYTES >= self.n - 1 {
            return None;
        }
        Some(desde / TRB_BYTES)
    }

    /// Lo que se le dice al controlador para que siga desde la posición de
    /// escritura: dirección con el ciclo en el bit 0.
    pub fn deq_actual(&self) -> u64 {
        self.bus_de(self.enq) | u64::from(self.ciclo)
    }

    /// Pasa el enlace: lo deja válido con el ciclo actual y da la vuelta.
    fn dar_vuelta(&mut self) {
        let enlace = Trb {
            parametro: self.bloque.bus,
            estado: 0,
            control: trb::tipo(trb::ENLACE) | trb::ALTERNAR | self.enlace | self.ciclo,
        };
        escribir_trb(self.bloque.virt, self.n - 1, &enlace);
        self.enq = 0;
        self.ciclo ^= 1;
    }

    /// Escribe un trabajo (TD) de uno o más TRB seguidos y devuelve la posición
    /// del primero. Si no cabe antes del enlace, rellena con TRB sin efecto y
    /// da la vuelta, para que un TD nunca cruce el enlace. El primer TRB se
    /// escribe al final, para que el controlador no vea un TD a medias.
    pub fn encolar(&mut self, trbs: &[Trb]) -> usize {
        let k = trbs.len();
        if k == 0 {
            return self.enq;
        }
        if self.enq + k > self.n - 1 {
            while self.enq < self.n - 1 {
                let relleno = Trb { parametro: 0, estado: 0, control: trb::tipo(trb::NADA) | self.ciclo };
                escribir_trb(self.bloque.virt, self.enq, &relleno);
                self.enq += 1;
            }
            self.dar_vuelta();
        }
        let primero = self.enq;
        for (i, t) in trbs.iter().enumerate().skip(1) {
            let mut t = *t;
            t.control = (t.control & !trb::CICLO) | self.ciclo;
            escribir_trb(self.bloque.virt, primero + i, &t);
        }
        let mut t0 = trbs[0];
        t0.control = (t0.control & !trb::CICLO) | self.ciclo;
        escribir_trb(self.bloque.virt, primero, &t0);
        self.enq += k;
        if self.enq == self.n - 1 {
            self.dar_vuelta();
        }
        primero
    }

    /// Si caben `k` TRB seguidos (con el relleno que haga falta) sin pisar los
    /// que hay desde `primero`, el trabajo más viejo sin terminar.
    pub fn caben(&self, k: usize, primero: Option<usize>) -> bool {
        let largo = self.n - 1;
        if k > largo - 1 {
            return false;
        }
        let usados = match primero {
            Some(p) => match (self.enq + largo - p) % largo {
                0 => largo,
                u => u,
            },
            None => 0,
        };
        let relleno = if self.enq + k > largo { largo - self.enq } else { 0 };
        usados + relleno + k < largo
    }

    /// Cuántos TRB de la posición `desde` (inclusive) a la `hasta` (inclusive)
    /// hay, dando la vuelta si hace falta.
    pub fn distancia(&self, desde: usize, hasta: usize) -> usize {
        let largo = self.n - 1;
        (hasta + largo - desde) % largo
    }

    pub fn liberar(self, pool: &mut PoolDma) {
        pool.liberar(self.bloque);
    }
}

/// Anillo de eventos (un segmento) con su tabla.
#[derive(Debug)]
pub struct AnilloEventos {
    pub segmento: Bloque,
    pub tabla: Bloque,
    pub n: usize,
    /// Siguiente posición a leer.
    pub deq: usize,
    /// Ciclo que marca un evento nuevo.
    pub ciclo: u32,
}

impl AnilloEventos {
    pub fn nuevo(pool: &mut PoolDma, n: usize) -> R<AnilloEventos> {
        let bytes = n * TRB_BYTES;
        let segmento = pool.reservar(bytes, bytes.max(64))?;
        let tabla = pool.reservar(TRB_BYTES, 64)?;
        // Una entrada: dirección del segmento y su largo en TRB.
        tabla.escribir64(0, segmento.bus);
        tabla.escribir32(8, n as u32);
        tabla.escribir32(12, 0);
        Ok(AnilloEventos { segmento, tabla, n, deq: 0, ciclo: 1 })
    }

    /// `true` si el controlador ya escribió un evento que no se ha sacado.
    pub fn hay(&self) -> bool {
        leer_trb(self.segmento.virt, self.deq).control & trb::CICLO == self.ciclo
    }

    /// Saca el siguiente evento, si el controlador ya lo escribió.
    pub fn siguiente(&mut self) -> Option<Trb> {
        let t = leer_trb(self.segmento.virt, self.deq);
        if t.control & trb::CICLO != self.ciclo {
            return None;
        }
        self.deq += 1;
        if self.deq == self.n {
            self.deq = 0;
            self.ciclo ^= 1;
        }
        Some(t)
    }

    /// Dirección de bus de la siguiente posición a leer.
    pub fn deq_bus(&self) -> u64 {
        self.segmento.bus + (self.deq * TRB_BYTES) as u64
    }

    pub fn liberar(self, pool: &mut PoolDma) {
        pool.liberar(self.segmento);
        pool.liberar(self.tabla);
    }
}
