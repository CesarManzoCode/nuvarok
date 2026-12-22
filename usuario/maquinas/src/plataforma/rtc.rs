//! El reloj de tiempo real MC146818 y su RAM CMOS (puertos `0x70`/`0x71`,
//! IRQ 8). La hora es la del anfitrión en UTC más lo que el invitado la haya
//! cambiado. La RAM CMOS sobrevive al reinicio de la máquina.

use alloc::sync::Arc;

use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{self, FechaHora};

use super::bus::Isa;
use super::interrupciones::{Fuente, Interrupciones, LineaVirtual};
use super::reloj::{Reloj, Temporizado};
use crate::interfaz::Linea;

const NS: i64 = 1_000_000_000;

const PIE: u8 = 1 << 6;
const AIE: u8 = 1 << 5;
const UIE: u8 = 1 << 4;
const IRQF: u8 = 1 << 7;

struct Estado {
    indice: u8,
    ram: [u8; 128],
    /// Nanosegundos que se suman a la hora del anfitrión.
    ajuste: i64,
    /// Hora detenida mientras el invitado la cambia (bit SET).
    detenida: Option<i64>,
    banderas: u8,
    periodica: Option<i64>,
    segundo: Option<i64>,
}

impl Estado {
    fn hora(&self) -> i64 {
        self.detenida.unwrap_or_else(|| tiempo::pared() + self.ajuste)
    }

    fn periodo(&self) -> Option<i64> {
        let mut tasa = self.ram[0x0A] & 0x0F;
        if tasa == 0 || self.ram[0x0B] & PIE == 0 {
            return None;
        }
        if tasa <= 2 {
            tasa += 7;
        }
        Some(NS * (1 << (tasa - 1)) / 32_768)
    }

    fn codificar(&self, v: u8) -> u8 {
        if self.ram[0x0B] & 4 != 0 { v } else { ((v / 10) << 4) | (v % 10) }
    }

    fn descodificar(&self, v: u8) -> u8 {
        if self.ram[0x0B] & 4 != 0 { v } else { (v >> 4) * 10 + (v & 0xF) }
    }

    fn codificar_hora(&self, h: u8) -> u8 {
        if self.ram[0x0B] & 2 != 0 {
            return self.codificar(h);
        }
        let doce = if h % 12 == 0 { 12 } else { h % 12 };
        self.codificar(doce) | if h >= 12 { 0x80 } else { 0 }
    }

    fn descodificar_hora(&self, v: u8) -> u8 {
        if self.ram[0x0B] & 2 != 0 {
            return self.descodificar(v);
        }
        self.descodificar(v & 0x7F) % 12 + if v & 0x80 != 0 { 12 } else { 0 }
    }

    fn leer(&mut self, registro: u8) -> u8 {
        let ns = self.hora();
        let f = FechaHora::desde_ns(ns);
        match registro {
            0x00 => self.codificar(f.segundo),
            0x02 => self.codificar(f.minuto),
            0x04 => self.codificar_hora(f.hora),
            // 1 = domingo; el 1970-01-01 fue jueves.
            0x06 => self.codificar(((ns.div_euclid(NS * 86_400) + 4).rem_euclid(7) + 1) as u8),
            0x07 => self.codificar(f.dia),
            0x08 => self.codificar(f.mes),
            0x09 => self.codificar(f.anio.rem_euclid(100) as u8),
            0x32 => self.codificar(f.anio.div_euclid(100) as u8),
            0x0A => {
                // UIP: los últimos 244 us de cada segundo.
                let actualizando = self.detenida.is_none() && ns.rem_euclid(NS) >= NS - 244_000;
                (self.ram[0x0A] & 0x7F) | (u8::from(actualizando) << 7)
            }
            0x0C => core::mem::take(&mut self.banderas),
            // La pila está bien.
            0x0D => 0x80,
            r => self.ram[usize::from(r)],
        }
    }

    fn escribir(&mut self, registro: u8, valor: u8) {
        match registro {
            0x00 | 0x02 | 0x04 | 0x07 | 0x08 | 0x09 | 0x32 => {
                let mut f = FechaHora::desde_ns(self.hora());
                let v = self.descodificar(valor);
                match registro {
                    0x00 => f.segundo = v,
                    0x02 => f.minuto = v,
                    0x04 => f.hora = self.descodificar_hora(valor),
                    0x07 => f.dia = v,
                    0x08 => f.mes = v,
                    0x09 => f.anio = f.anio.div_euclid(100) * 100 + i32::from(v),
                    _ => f.anio = i32::from(v) * 100 + f.anio.rem_euclid(100),
                }
                // Una fecha a medio escribir que no existe no cambia la hora.
                if let Some(nueva) = f.a_ns() {
                    match &mut self.detenida {
                        Some(d) => *d = nueva,
                        None => self.ajuste = nueva - tiempo::pared(),
                    }
                }
            }
            0x0A => self.ram[0x0A] = valor & 0x7F,
            0x0B => {
                let antes = self.ram[0x0B];
                self.ram[0x0B] = valor;
                if valor & 0x80 != 0 && antes & 0x80 == 0 {
                    self.detenida = Some(self.hora());
                } else if valor & 0x80 == 0
                    && let Some(d) = self.detenida.take()
                {
                    self.ajuste = d - tiempo::pared();
                }
            }
            0x0C | 0x0D => {}
            r => self.ram[usize::from(r)] = valor,
        }
    }

    fn alarma(&self, f: &FechaHora) -> bool {
        // Un valor con los dos bits altos puestos vale para cualquiera.
        let vale = |alarma: u8, actual: u8| alarma & 0xC0 == 0xC0 || alarma == actual;
        vale(self.ram[1], self.codificar(f.segundo))
            && vale(self.ram[3], self.codificar(f.minuto))
            && vale(self.ram[5], self.codificar_hora(f.hora))
    }
}

pub struct Rtc {
    estado: Mutex<Estado>,
    reloj: Arc<Reloj>,
    irq8: LineaVirtual,
}

impl Rtc {
    pub fn nuevo(reloj: Arc<Reloj>, tejido: Arc<Interrupciones>) -> Rtc {
        let mut ram = [0u8; 128];
        ram[0x0A] = 0x26;
        ram[0x0B] = 0x02;
        Rtc {
            estado: Mutex::new(Estado { indice: 0, ram, ajuste: 0, detenida: None, banderas: 0, periodica: None, segundo: None }),
            reloj,
            irq8: LineaVirtual::nueva(tejido, Fuente::isa(8).sustituible()),
        }
    }

    fn actualizar_linea(&self, e: &mut Estado) {
        let pide = e.banderas & (e.ram[0x0B] & (PIE | AIE | UIE)) != 0;
        if pide {
            e.banderas |= IRQF;
        }
        self.irq8.nivel(pide);
    }

    fn programar(&self, e: &mut Estado) {
        let ahora = self.reloj.ahora();
        match e.periodo() {
            Some(p) => {
                if e.periodica.is_none_or(|x| x - ahora > p) {
                    e.periodica = Some(ahora + p);
                }
            }
            None => e.periodica = None,
        }
        if e.ram[0x0B] & (AIE | UIE) == 0 {
            e.segundo = None;
        } else if e.segundo.is_none() {
            e.segundo = Some(ahora + NS - e.hora().rem_euclid(NS));
        }
        self.reloj.avisar();
    }
}

impl Isa for Rtc {
    fn leer_puerto(&self, puerto: u16) -> u8 {
        if puerto != 0x71 {
            return 0xFF;
        }
        let mut e = self.estado.tomar();
        let registro = e.indice;
        let v = e.leer(registro);
        if registro == 0x0C {
            self.irq8.nivel(false);
        }
        v
    }

    fn escribir_puerto(&self, puerto: u16, valor: u8) {
        let mut e = self.estado.tomar();
        match puerto {
            0x70 => e.indice = valor & 0x7F,
            0x71 => {
                let registro = e.indice;
                e.escribir(registro, valor);
                if matches!(registro, 0x0A | 0x0B) {
                    self.actualizar_linea(&mut e);
                    self.programar(&mut e);
                }
            }
            _ => {}
        }
    }

    fn reiniciar_isa(&self) {
        // RESET apaga las interrupciones; la hora y la RAM se conservan.
        let mut e = self.estado.tomar();
        e.ram[0x0B] &= !(PIE | AIE | UIE);
        e.banderas = 0;
        e.periodica = None;
        e.segundo = None;
    }
}

impl Temporizado for Rtc {
    fn proximo(&self) -> Option<i64> {
        let e = self.estado.tomar();
        match (e.periodica, e.segundo) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn vencer(&self, ahora: i64) {
        let mut e = self.estado.tomar();
        if let Some(p) = e.periodica.filter(|p| *p <= ahora)
            && let Some(periodo) = e.periodo()
        {
            e.periodica = Some(ahora + periodo - (ahora - p) % periodo);
            e.banderas |= PIE;
        }
        if let Some(s) = e.segundo.filter(|s| *s <= ahora) {
            e.segundo = Some(ahora + NS - (ahora - s) % NS);
            e.banderas |= UIE;
            let f = FechaHora::desde_ns(e.hora());
            if e.alarma(&f) {
                e.banderas |= AIE;
            }
        }
        self.actualizar_linea(&mut e);
    }
}
