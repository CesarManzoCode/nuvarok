//! El orden de recepción de las agregaciones: el firmware entrega las tramas de
//! un acuerdo de `BlockAck` según llegan, con su número, y aquí salen en orden.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use controlador::familias::wifi::Mac;

/// Los números de secuencia van módulo 4096.
const MODULO: u16 = 0x1000;
/// Lo que se espera una trama que falta antes de seguir sin ella.
const ESPERA_NS: i64 = 100_000_000;
/// Ventana más grande que se acepta.
pub const VENTANA: u16 = 64;

struct Ventana {
    par: Mac,
    tid: u8,
    inicio: u16,
    huecos: VecDeque<Option<Vec<u8>>>,
    /// Desde cuándo hay tramas detenidas por una que falta.
    detenida: Option<i64>,
}

impl Ventana {
    /// Cuánto va `numero` por delante del comienzo.
    fn delante(&self, numero: u16) -> u16 {
        numero.wrapping_sub(self.inicio) & (MODULO - 1)
    }

    /// Corre la ventana `cuanto` números, entregando lo que sale de ella.
    fn correr(&mut self, cuanto: u16, salida: &mut Vec<Vec<u8>>) {
        for _ in 0..usize::from(cuanto).min(self.huecos.len()) {
            if let Some(t) = self.huecos.pop_front() {
                salida.extend(t);
                self.huecos.push_back(None);
            }
        }
        self.inicio = self.inicio.wrapping_add(cuanto) & (MODULO - 1);
    }

    /// Entrega lo que ya está seguido desde el comienzo.
    fn soltar(&mut self, salida: &mut Vec<Vec<u8>>, ahora: i64) {
        let mut avanzo = false;
        while self.huecos.front().is_some_and(Option::is_some) {
            self.correr(1, salida);
            avanzo = true;
        }
        if self.huecos.iter().all(Option::is_none) {
            self.detenida = None;
        } else if avanzo || self.detenida.is_none() {
            self.detenida = Some(ahora);
        }
    }

    fn vaciar(&mut self, salida: &mut Vec<Vec<u8>>) {
        salida.extend(self.huecos.iter_mut().filter_map(Option::take));
        self.detenida = None;
    }
}

#[derive(Default)]
pub struct Reorden {
    ventanas: Vec<Ventana>,
}

impl Reorden {
    fn de(&mut self, par: Mac, tid: u8) -> Option<&mut Ventana> {
        self.ventanas.iter_mut().find(|v| v.par == par && v.tid == tid)
    }

    pub fn abrir(&mut self, par: Mac, tid: u8, tamano: u16, inicio: u16, salida: &mut Vec<Vec<u8>>) {
        self.cerrar(par, tid, salida);
        // Ocho identificadores de tráfico por cada par posible.
        if self.ventanas.len() >= 256 {
            return;
        }
        let tamano = usize::from(tamano.clamp(1, VENTANA));
        let huecos = (0..tamano).map(|_| None).collect();
        self.ventanas.push(Ventana { par, tid, inicio: inicio & (MODULO - 1), huecos, detenida: None });
    }

    pub fn cerrar(&mut self, par: Mac, tid: u8, salida: &mut Vec<Vec<u8>>) {
        if let Some(v) = self.de(par, tid) {
            v.vaciar(salida);
        }
        self.ventanas.retain(|v| v.par != par || v.tid != tid);
    }

    pub fn cerrar_de(&mut self, par: Mac) {
        self.ventanas.retain(|v| v.par != par);
    }

    pub fn olvidar(&mut self) {
        self.ventanas.clear();
    }

    pub fn meter(&mut self, par: Mac, tid: u8, numero: u16, trama: Vec<u8>, ahora: i64, salida: &mut Vec<Vec<u8>>) {
        let Some(v) = self.de(par, tid) else {
            salida.push(trama);
            return;
        };
        let mut delante = v.delante(numero);
        // Atrás de la ventana: repetida o ya dada por perdida.
        if delante >= MODULO / 2 {
            return;
        }
        let tamano = v.huecos.len() as u16;
        if delante >= tamano {
            v.correr(delante - (tamano - 1), salida);
            delante = tamano - 1;
        }
        if let Some(h) = v.huecos.get_mut(usize::from(delante))
            && h.is_none()
        {
            *h = Some(trama);
        }
        v.soltar(salida, ahora);
    }

    /// Un `BlockAckReq`: lo anterior a `numero` ya no va a llegar.
    pub fn avanzar(&mut self, par: Mac, tid: u8, numero: u16, ahora: i64, salida: &mut Vec<Vec<u8>>) {
        if let Some(v) = self.de(par, tid) {
            let delante = v.delante(numero);
            if delante < MODULO / 2 {
                v.correr(delante, salida);
                v.soltar(salida, ahora);
            }
        }
    }

    /// Deja de esperar las tramas que llevan demasiado sin llegar.
    pub fn vencer(&mut self, ahora: i64, salida: &mut Vec<Vec<u8>>) {
        for v in &mut self.ventanas {
            if v.detenida.is_some_and(|d| ahora.saturating_sub(d) > ESPERA_NS) {
                let falta = v.huecos.iter().position(Option::is_some).unwrap_or(0);
                v.correr(falta as u16, salida);
                v.soltar(salida, ahora);
            }
        }
    }
}
