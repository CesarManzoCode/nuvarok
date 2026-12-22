//! Un puerto serie 16550A. Lo que el invitado transmite queda en un búfer que
//! lee el anfitrión; lo que el anfitrión envía llega por la cola de recepción.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::{Condvar, Mutex};
use biblioteca::tiempo::{self, Duracion};

use super::bus::Isa;
use super::interrupciones::{Fuente, Interrupciones, LineaVirtual};
use crate::interfaz::Linea;

/// Lo más que se guarda sin leer en cada sentido (lo más viejo se pierde).
const TOPE: usize = 1 << 20;

#[derive(Default)]
struct Registros {
    ier: u8,
    fifo: bool,
    lcr: u8,
    mcr: u8,
    scr: u8,
    divisor: [u8; 2],
    /// Falta avisar de que el transmisor quedó vacío.
    vacio_pendiente: bool,
    sobrepasado: bool,
}

struct Estado {
    r: Registros,
    recibidos: VecDeque<u8>,
    enviados: Vec<u8>,
}

pub struct Serie {
    estado: Mutex<Estado>,
    salida: Condvar,
    irq: LineaVirtual,
}

impl Serie {
    pub fn nueva(tejido: Arc<Interrupciones>, irq: u8) -> Serie {
        Serie {
            estado: Mutex::new(Estado { r: Registros::default(), recibidos: VecDeque::new(), enviados: Vec::new() }),
            salida: Condvar::new(),
            irq: LineaVirtual::nueva(tejido, Fuente::isa(irq)),
        }
    }

    /// Identificación de la interrupción de mayor prioridad.
    fn causa(e: &Estado) -> u8 {
        if e.r.ier & 4 != 0 && e.r.sobrepasado {
            0x06
        } else if e.r.ier & 1 != 0 && !e.recibidos.is_empty() {
            0x04
        } else if e.r.ier & 2 != 0 && e.r.vacio_pendiente {
            0x02
        } else {
            0x01
        }
    }

    fn actualizar(&self, e: &Estado) {
        // En una PC la línea pasa por OUT2 (MCR bit 3).
        self.irq.nivel(e.r.mcr & 8 != 0 && Self::causa(e) != 0x01);
    }

    /// Bytes que llegan al invitado.
    pub fn enviar(&self, datos: &[u8]) {
        let mut e = self.estado.tomar();
        for &b in datos {
            if e.recibidos.len() >= TOPE {
                e.r.sobrepasado = true;
                break;
            }
            e.recibidos.push_back(b);
        }
        self.actualizar(&e);
    }

    /// Saca lo que el invitado transmitió desde la última vez.
    pub fn recibir(&self) -> Vec<u8> {
        core::mem::take(&mut self.estado.tomar().enviados)
    }

    /// Espera a que lo transmitido sin leer cumpla `listo` (a lo más `ms`) y lo
    /// saca, cumpla o no.
    pub fn recibir_hasta(&self, ms: u64, listo: impl Fn(&[u8]) -> bool) -> Vec<u8> {
        let plazo = tiempo::plazo_en(Duracion::desde_ms(ms));
        let mut e = self.estado.tomar();
        while !listo(&e.enviados) {
            let (guarda, vencido) = self.salida.esperar_hasta(e, plazo);
            e = guarda;
            if vencido {
                break;
            }
        }
        core::mem::take(&mut e.enviados)
    }
}

impl Isa for Serie {
    fn leer_puerto(&self, puerto: u16) -> u8 {
        let mut e = self.estado.tomar();
        let dlab = e.r.lcr & 0x80 != 0;
        let v = match puerto & 7 {
            0 if dlab => e.r.divisor[0],
            0 => e.recibidos.pop_front().unwrap_or(0),
            1 if dlab => e.r.divisor[1],
            1 => e.r.ier,
            2 => {
                let causa = Self::causa(&e);
                if causa == 0x02 {
                    e.r.vacio_pendiente = false;
                }
                causa | if e.r.fifo { 0xC0 } else { 0 }
            }
            3 => e.r.lcr,
            4 => e.r.mcr,
            5 => {
                let v = 0x60 | u8::from(!e.recibidos.is_empty()) | (u8::from(e.r.sobrepasado) << 1);
                e.r.sobrepasado = false;
                v
            }
            6 => {
                if e.r.mcr & 0x10 != 0 {
                    // En lazo, las salidas vuelven por las entradas.
                    let m = e.r.mcr;
                    ((m & 1) << 5) | ((m & 2) << 3) | ((m & 4) << 4) | ((m & 8) << 4)
                } else {
                    0xB0
                }
            }
            _ => e.r.scr,
        };
        self.actualizar(&e);
        v
    }

    fn escribir_puerto(&self, puerto: u16, valor: u8) {
        let mut e = self.estado.tomar();
        let dlab = e.r.lcr & 0x80 != 0;
        match puerto & 7 {
            0 if dlab => e.r.divisor[0] = valor,
            0 => {
                if e.r.mcr & 0x10 != 0 {
                    e.recibidos.push_back(valor);
                } else {
                    if e.enviados.len() >= TOPE {
                        e.enviados.drain(..TOPE / 4);
                    }
                    e.enviados.push(valor);
                    self.salida.avisar_todos();
                }
                // Sale enseguida: el transmisor vuelve a estar vacío.
                e.r.vacio_pendiente = false;
                self.actualizar(&e);
                e.r.vacio_pendiente = true;
            }
            1 if dlab => e.r.divisor[1] = valor,
            1 => {
                if valor & 2 != 0 && e.r.ier & 2 == 0 {
                    e.r.vacio_pendiente = true;
                }
                e.r.ier = valor & 0x0F;
            }
            2 => {
                e.r.fifo = valor & 1 != 0;
                if valor & 2 != 0 {
                    e.recibidos.clear();
                }
            }
            3 => e.r.lcr = valor,
            4 => e.r.mcr = valor & 0x1F,
            7 => e.r.scr = valor,
            _ => {}
        }
        self.actualizar(&e);
    }

    fn reiniciar_isa(&self) {
        let mut e = self.estado.tomar();
        e.r = Registros::default();
        e.recibidos.clear();
        self.actualizar(&e);
    }
}
