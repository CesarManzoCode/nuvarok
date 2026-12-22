//! El temporizador 8254: tres canales a 1,193182 MHz. El canal 0 da la IRQ 0;
//! el 2 se gobierna y se lee por el puerto `0x61`.

use alloc::sync::Arc;

use biblioteca::sinc::Mutex;

use super::bus::Isa;
use super::interrupciones::{Fuente, Interrupciones, LineaVirtual};
use super::reloj::{Reloj, Temporizado};
use crate::interfaz::Linea;

pub const FRECUENCIA_HZ: u64 = 1_193_182;
const PERIODO_MINIMO_NS: i64 = 50_000;

fn tics(ns: i64) -> u64 {
    (ns.max(0) as u128 * u128::from(FRECUENCIA_HZ) / 1_000_000_000) as u64
}

/// Nanosegundos que tardan `n` tics, redondeando hacia arriba.
fn ns_de(n: u64) -> i64 {
    (u128::from(n) * 1_000_000_000).div_ceil(u128::from(FRECUENCIA_HZ)) as i64
}

#[derive(Clone, Copy, Default)]
struct Canal {
    modo: u8,
    /// 1 byte bajo, 2 byte alto, 3 los dos.
    acceso: u8,
    /// Cuenta de recarga (1..=65536).
    recarga: u32,
    cargado: bool,
    inicio: i64,
    /// Tics transcurridos cuando se cerró la puerta.
    detenido: Option<u64>,
    bajo: u8,
    escribe_alto: bool,
    lee_alto: bool,
    trabado: Option<u16>,
    estado_trabado: Option<u8>,
}

impl Canal {
    fn transcurridos(&self, ahora: i64) -> u64 {
        self.detenido.unwrap_or_else(|| tics(ahora - self.inicio))
    }

    fn cuenta(&self, ahora: i64) -> u16 {
        if !self.cargado {
            return self.recarga as u16;
        }
        let t = self.transcurridos(ahora);
        let n = u64::from(self.recarga.max(1));
        (match self.modo {
            2 => n - t % n,
            3 => n - (t.wrapping_mul(2)) % n,
            _ => n.wrapping_sub(t),
        }) as u16
    }

    fn salida(&self, ahora: i64) -> bool {
        if !self.cargado {
            return self.modo != 0;
        }
        let t = self.transcurridos(ahora);
        let n = u64::from(self.recarga.max(1));
        match self.modo {
            0 | 1 => t >= n,
            2 => t % n != n - 1,
            3 => t % n < n.div_ceil(2),
            _ => t != n,
        }
    }

    fn periodico(&self) -> bool {
        matches!(self.modo, 2 | 3)
    }

    fn control(&mut self, valor: u8) {
        let acceso = (valor >> 4) & 3;
        let mut modo = (valor >> 1) & 7;
        if modo > 5 {
            modo -= 4;
        }
        *self = Canal { modo, acceso, recarga: self.recarga, ..Canal::default() };
    }

    fn trabar(&mut self, ahora: i64) {
        if self.trabado.is_none() {
            self.trabado = Some(self.cuenta(ahora));
            self.lee_alto = false;
        }
    }

    fn leer(&mut self, ahora: i64) -> u8 {
        if let Some(estado) = self.estado_trabado.take() {
            return estado;
        }
        let valor = self.trabado.unwrap_or_else(|| self.cuenta(ahora));
        let [bajo, alto] = valor.to_le_bytes();
        let (byte, ultimo) = match self.acceso {
            1 => (bajo, true),
            2 => (alto, true),
            _ => {
                let byte = if self.lee_alto { alto } else { bajo };
                self.lee_alto = !self.lee_alto;
                (byte, !self.lee_alto)
            }
        };
        if ultimo {
            self.trabado = None;
        }
        byte
    }

    /// Escribe un byte de la cuenta. `true` si la cuenta quedó cargada.
    fn escribir(&mut self, valor: u8, ahora: i64) -> bool {
        let cuenta = match self.acceso {
            1 => u16::from(valor),
            2 => u16::from(valor) << 8,
            _ => {
                if !self.escribe_alto {
                    self.bajo = valor;
                    self.escribe_alto = true;
                    return false;
                }
                self.escribe_alto = false;
                u16::from_le_bytes([self.bajo, valor])
            }
        };
        self.recarga = if cuenta == 0 { 0x1_0000 } else { u32::from(cuenta) };
        self.cargado = true;
        self.inicio = ahora;
        if self.detenido.is_some() {
            self.detenido = Some(0);
        }
        true
    }

    fn puerta(&mut self, abierta: bool, ahora: i64) {
        match (abierta, self.detenido) {
            (false, None) => self.detenido = Some(self.transcurridos(ahora)),
            (true, Some(t)) => {
                // En los modos 0 y 4 la cuenta sigue; en los demás empieza de nuevo.
                self.inicio = ahora - if matches!(self.modo, 0 | 4) { ns_de(t) } else { 0 };
                self.detenido = None;
            }
            _ => {}
        }
    }
}

struct Estado {
    canales: [Canal; 3],
    /// Bits 0 y 1 del puerto 0x61 (puerta del canal 2 y altavoz).
    puerto_61: u8,
    /// Próximo vencimiento del canal 0.
    proximo: Option<i64>,
}

fn estado_inicial() -> Estado {
    let mut canales = [Canal { modo: 2, acceso: 3, recarga: 0x1_0000, ..Canal::default() }; 3];
    canales[2].detenido = Some(0);
    Estado { canales, puerto_61: 0, proximo: None }
}

pub struct Pit {
    estado: Mutex<Estado>,
    reloj: Arc<Reloj>,
    irq0: LineaVirtual,
}

impl Pit {
    pub fn nuevo(reloj: Arc<Reloj>, tejido: Arc<Interrupciones>) -> Pit {
        Pit {
            estado: Mutex::new(estado_inicial()),
            reloj,
            irq0: LineaVirtual::nueva(tejido, Fuente::isa(0).sustituible()),
        }
    }
}

impl Isa for Pit {
    fn leer_puerto(&self, puerto: u16) -> u8 {
        let ahora = self.reloj.ahora();
        let mut e = self.estado.tomar();
        match puerto {
            0x40..=0x42 => e.canales[usize::from(puerto - 0x40)].leer(ahora),
            0x61 => {
                // Bit 4: el refresco de memoria, que cambia cada 15 us.
                let refresco = ((ahora / 15_085) & 1) as u8;
                e.puerto_61 | (refresco << 4) | (u8::from(e.canales[2].salida(ahora)) << 5)
            }
            _ => 0xFF,
        }
    }

    fn escribir_puerto(&self, puerto: u16, valor: u8) {
        let ahora = self.reloj.ahora();
        let mut e = self.estado.tomar();
        match puerto {
            0x40..=0x42 => {
                let i = usize::from(puerto - 0x40);
                if e.canales[i].escribir(valor, ahora) && i == 0 {
                    let c = e.canales[0];
                    let plazo = ns_de(u64::from(c.recarga));
                    e.proximo = Some(ahora + if c.periodico() { plazo.max(PERIODO_MINIMO_NS) } else { plazo });
                    self.irq0.nivel(false);
                    self.reloj.avisar();
                }
            }
            0x43 => {
                let canal = valor >> 6;
                if canal == 3 {
                    // Orden de relectura.
                    for i in 0..3 {
                        if valor & (2 << i) == 0 {
                            continue;
                        }
                        let c = &mut e.canales[i];
                        if valor & 0x20 == 0 {
                            c.trabar(ahora);
                        }
                        if valor & 0x10 == 0 && c.estado_trabado.is_none() {
                            c.estado_trabado = Some(
                                (u8::from(c.salida(ahora)) << 7)
                                    | (u8::from(!c.cargado) << 6)
                                    | (c.acceso << 4)
                                    | (c.modo << 1),
                            );
                        }
                    }
                } else if valor & 0x30 == 0 {
                    e.canales[usize::from(canal)].trabar(ahora);
                } else {
                    e.canales[usize::from(canal)].control(valor);
                    if canal == 2 && e.puerto_61 & 1 == 0 {
                        e.canales[2].detenido = Some(0);
                    }
                    if canal == 0 {
                        e.proximo = None;
                        self.irq0.nivel(false);
                    }
                }
            }
            0x61 => {
                e.puerto_61 = valor & 3;
                e.canales[2].puerta(valor & 1 != 0, ahora);
            }
            _ => {}
        }
    }

    fn reiniciar_isa(&self) {
        *self.estado.tomar() = estado_inicial();
    }
}

impl Temporizado for Pit {
    fn proximo(&self) -> Option<i64> {
        self.estado.tomar().proximo
    }

    fn vencer(&self, ahora: i64) {
        let mut e = self.estado.tomar();
        let Some(proximo) = e.proximo.filter(|p| *p <= ahora) else {
            return;
        };
        let c = e.canales[0];
        if c.periodico() {
            let periodo = ns_de(u64::from(c.recarga)).max(PERIODO_MINIMO_NS);
            e.proximo = Some(ahora + periodo - (ahora - proximo) % periodo);
            self.irq0.pulso();
        } else {
            e.proximo = None;
            // La salida sube al llegar a cero y se queda arriba.
            self.irq0.nivel(true);
        }
    }
}
