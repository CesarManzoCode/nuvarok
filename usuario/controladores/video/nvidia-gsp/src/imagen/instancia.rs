//! La memoria de instancia de la pantalla: la tabla con que un canal busca un
//! objeto por su nombre, y los objetos que dicen qué memoria alcanza. Desde
//! Blackwell los canales llevan direcciones y esto queda vacío.

use alloc::rc::Rc;
use core::cell::Cell;

use controlador::{Causa, Fallo};

use crate::datos::Datos;
use crate::memoria::{BuferVideo, Video};
use crate::rm::Rm;

const LARGO: u64 = 0x1_0000;
const TABLA: usize = 0x2000;
/// Bits con que se elige un lugar de la tabla (8 bytes cada uno).
const BITS: u32 = 10;

const PEDIDO_MEMORIA: u32 = 0x2080_0a49;
const EN_VIDEO: u32 = 2;
const COMBINA_ESCRITURAS: u32 = 2;

/// Los nombres con que los canales piden cada memoria.
pub const AVISOS: u32 = 0xf000_0000;
pub const VIDEO: u32 = 0xf000_0001;

pub struct Instancia {
    memoria: BuferVideo,
    /// El próximo objeto libre.
    siguiente: Cell<usize>,
}

impl Instancia {
    pub fn nueva(rm: &Rc<Rm>, video: &Rc<Video>) -> Result<Instancia, Fallo> {
        let memoria = video.reservar(LARGO, LARGO)?;
        video.asentar();
        let i = Instancia { memoria, siguiente: Cell::new(TABLA) };
        i.entregar(rm)?;
        Ok(i)
    }

    /// Le dice al RM dónde está.
    fn entregar(&self, rm: &Rm) -> Result<(), Fallo> {
        let mut p = Datos::nuevos(0x18);
        p.p64(0, self.memoria.inicio());
        p.p64(8, LARGO);
        p.p32(0x10, EN_VIDEO);
        p.p32(0x14, COMBINA_ESCRITURAS);
        rm.interno(PEDIDO_MEMORIA, &p).map_err(|f| f.en("la memoria de instancia de la pantalla")).map(|_| ())
    }

    /// Un objeto que alcanza la memoria de video de `desde` a `ultimo`, y dónde quedó.
    pub fn alcance(&self, desde: u64, ultimo: u64) -> Result<u32, Fallo> {
        let d = self.siguiente.get();
        if d + 0x20 > LARGO as usize {
            return Err(Fallo::nuevo(Causa::Lleno, "la memoria de instancia de la pantalla"));
        }
        self.siguiente.set(d + 0x20);
        // Memoria de video, lectura y escritura, lineal.
        self.memoria.escribir32(d, 1 | 4 | 0x40);
        self.memoria.escribir32(d + 4, (desde >> 8) as u32);
        self.memoria.escribir32(d + 8, (desde >> 40) as u32);
        self.memoria.escribir32(d + 0xc, (ultimo >> 8) as u32);
        self.memoria.escribir32(d + 0x10, (ultimo >> 40) as u32);
        Ok(d as u32)
    }

    /// Le da a un canal el objeto que está en `donde`, con el nombre `nombre`.
    pub fn nombrar(&self, canal: u32, cliente: u32, nombre: u32, donde: u32) -> Result<(), Fallo> {
        let mut lugar = 0;
        let mut resto = nombre;
        while resto != 0 {
            lugar ^= resto & ((1 << BITS) - 1);
            resto >>= BITS;
        }
        lugar ^= canal << (BITS - 4);
        lugar &= (1 << BITS) - 1;
        for n in 0..1u32 << BITS {
            let d = ((lugar + n) & ((1 << BITS) - 1)) as usize * 8;
            if self.memoria.leer32(d + 4) == 0 {
                self.memoria.escribir32(d, nombre);
                self.memoria.escribir32(d + 4, canal << 25 | cliente & 0x3fff | donde << 9);
                self.memoria.video().asentar();
                return Ok(());
            }
        }
        Err(Fallo::nuevo(Causa::Lleno, "la tabla de nombres de la pantalla"))
    }
}
