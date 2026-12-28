//! El canal con el GuC: un anillo de mensajes hacia él y otro de vuelta, en
//! memoria. Lo que llega se comprueba antes de usarlo.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::Fallo;
use controlador::pci::dma;

use crate::gt::Gt;
use crate::memoria::{Bufer, Gestor, Vista};
use crate::mmio::Mmio;

const DESCRIPTOR_IDA: usize = 0;
const DESCRIPTOR_VUELTA: usize = 0x800;
const IDA: usize = 0x1000;
const VUELTA: usize = 0x2000;
const LARGO_IDA: usize = 4096;
const LARGO_VUELTA: usize = 128 * 1024;
/// En un descriptor: la cabeza, la cola (en palabras) y el estado.
const CABEZA: usize = 0;
const COLA: usize = 4;
const ESTADO: usize = 8;

/// Quién manda, en la primera palabra de un mensaje: 1 es el GuC.
pub const DEL_GUC: u32 = 1 << 31;
pub const PEDIDO: u32 = 0;
pub const AVISO: u32 = 1;
/// Un pedido que solo contesta si falla.
pub const PEDIDO_RAPIDO: u32 = 2;
pub const OCUPADO: u32 = 3;
pub const REINTENTAR: u32 = 5;
pub const RECHAZO: u32 = 6;
pub const HECHO: u32 = 7;

pub fn tipo(primera: u32) -> u32 {
    primera >> 28 & 7
}

/// El que avisa de que hay algo nuevo.
const TIMBRE: u32 = 0x19_01f0;
const TIMBRE_MEDIOS: u32 = 0x19_0304;

pub fn llamar(gt: &Gt) {
    gt.escribir(if gt.medios { TIMBRE_MEDIOS } else { TIMBRE }, 1);
}

pub struct Mensaje {
    /// El número del pedido que contesta.
    pub numero: u16,
    pub palabras: Vec<u32>,
}

pub struct Canal {
    pub b: Bufer,
    v: Vista,
    cola: usize,
    cabeza: usize,
    numero: u16,
}

/// Lo que se le dice al GuC de un anillo: descriptor, mensajes y largo.
pub struct Sitio {
    pub descriptor: u64,
    pub mensajes: u64,
    pub largo: u32,
}

impl Canal {
    pub fn nuevo(mmio: &Mmio, gestor: &mut Gestor) -> Result<Canal, Fallo> {
        let largo = (VUELTA + LARGO_VUELTA) as u64;
        let b = gestor.crear(mmio, largo, false)?;
        match Vista::nueva(&b.memoria, largo) {
            Ok(v) => Ok(Canal { b, v, cola: 0, cabeza: 0, numero: 0 }),
            Err(f) => {
                gestor.soltar(mmio, b);
                Err(f)
            }
        }
    }

    pub fn soltar(self, mmio: &Mmio, gestor: &mut Gestor) {
        let Canal { b, v, .. } = self;
        drop(v);
        gestor.soltar(mmio, b);
    }

    pub fn vaciar(&mut self) {
        self.v.poner_cero();
        (self.cola, self.cabeza) = (0, 0);
    }

    pub fn ida(&self) -> Sitio {
        Sitio { descriptor: self.b.ggtt + DESCRIPTOR_IDA as u64, mensajes: self.b.ggtt + IDA as u64, largo: LARGO_IDA as u32 }
    }

    pub fn vuelta(&self) -> Sitio {
        Sitio { descriptor: self.b.ggtt + DESCRIPTOR_VUELTA as u64, mensajes: self.b.ggtt + VUELTA as u64, largo: LARGO_VUELTA as u32 }
    }

    fn cabe(&self, palabras: usize) -> bool {
        let total = LARGO_IDA / 4;
        let cabeza = self.v.leer32(DESCRIPTOR_IDA + CABEZA) as usize;
        let ocupado = (self.cola + total).saturating_sub(cabeza) % total;
        // Lleno del todo se vería vacío.
        cabeza < total && total - ocupado > palabras
    }

    /// Manda `orden` (la primera palabra es la acción) y devuelve su número.
    pub fn mandar(&mut self, gt: &Gt, tipo: u32, orden: &[u32]) -> Result<u16, Fallo> {
        let estado = self.v.leer32(DESCRIPTOR_IDA + ESTADO);
        if estado != 0 {
            return Err(Fallo::protocolo(format!("el canal hacia el GuC quedó roto (estado {estado:#x})")));
        }
        let Some((&accion, datos)) = orden.split_first() else {
            return Err(Fallo::protocolo("un mensaje vacío para el GuC"));
        };
        let total = LARGO_IDA / 4;
        let largo = orden.len() + 1;
        // Si no cabe hasta el final, lo que queda se llena de ceros.
        let resto = if self.cola + largo > total { total - self.cola } else { 0 };
        if largo + resto >= total || !espera::hasta(100_000, || self.cabe(largo + resto)) {
            return Err(Fallo::plazo(&format!("sitio en el canal del GuC para la acción {accion:#x}")));
        }
        if resto > 0 {
            for i in self.cola..total {
                self.v.escribir32(IDA + i * 4, 0);
            }
            self.cola = 0;
        }
        self.numero = self.numero.wrapping_add(1) & 0x7fff;
        let cabecera = u32::from(self.numero) << 16 | orden.len() as u32;
        let mensaje = [cabecera, tipo << 28 | accion].into_iter().chain(datos.iter().copied());
        for (i, p) in mensaje.enumerate() {
            self.v.escribir32(IDA + (self.cola + i) * 4, p);
        }
        dma::barrera();
        self.cola = (self.cola + largo) % total;
        self.v.escribir32(DESCRIPTOR_IDA + COLA, self.cola as u32);
        dma::barrera();
        llamar(gt);
        Ok(self.numero)
    }

    /// El siguiente mensaje del GuC, si hay.
    pub fn leer(&mut self) -> Result<Option<Mensaje>, Fallo> {
        let total = LARGO_VUELTA / 4;
        let estado = self.v.leer32(DESCRIPTOR_VUELTA + ESTADO);
        if estado != 0 {
            return Err(Fallo::protocolo(format!("el canal desde el GuC quedó roto (estado {estado:#x})")));
        }
        let cola = self.v.leer32(DESCRIPTOR_VUELTA + COLA) as usize;
        if cola >= total {
            return Err(Fallo::protocolo(format!("la cola del canal del GuC está en {cola}, fuera de sus {total} palabras")));
        }
        let hay = (cola + total - self.cabeza) % total;
        if hay == 0 {
            return Ok(None);
        }
        dma::recoger();
        let palabra = |i: usize| self.v.leer32(VUELTA + (self.cabeza + i) % total * 4);
        let cabecera = palabra(0);
        let largo = (cabecera & 0xff) as usize;
        if largo == 0 || largo + 1 > hay {
            return Err(Fallo::protocolo(format!("un mensaje del GuC de {largo} palabras y solo hay {hay}")));
        }
        let palabras = (1..=largo).map(palabra).collect();
        self.cabeza = (self.cabeza + largo + 1) % total;
        self.v.escribir32(DESCRIPTOR_VUELTA + CABEZA, self.cabeza as u32);
        Ok(Some(Mensaje { numero: (cabecera >> 16) as u16, palabras }))
    }
}
