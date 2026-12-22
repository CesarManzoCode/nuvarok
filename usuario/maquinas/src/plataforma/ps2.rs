//! El controlador 8042 con teclado (IRQ 1) y ratón (IRQ 12) PS/2.

use alloc::collections::VecDeque;
use alloc::sync::Arc;

use biblioteca::sinc::{Mutex, Una};

use super::bus::Isa;
use super::interrupciones::{Fuente, Interrupciones, LineaVirtual};
use super::sistema::Mandos;
use crate::interfaz::Linea;

const TOPE: usize = 256;

const RESPUESTA_BIEN: u8 = 0xFA;

/// Traducción del 8042 de los códigos del juego 2 al juego 1.
const TRADUCCION: [u8; 0x85] = [
    0xff, 0x43, 0x41, 0x3f, 0x3d, 0x3b, 0x3c, 0x58, 0x64, 0x44, 0x42, 0x40, 0x3e, 0x0f, 0x29, 0x59, //
    0x65, 0x38, 0x2a, 0x70, 0x1d, 0x10, 0x02, 0x5a, 0x66, 0x71, 0x2c, 0x1f, 0x1e, 0x11, 0x03, 0x5b, //
    0x67, 0x2e, 0x2d, 0x20, 0x12, 0x05, 0x04, 0x5c, 0x68, 0x39, 0x2f, 0x21, 0x14, 0x13, 0x06, 0x5d, //
    0x69, 0x31, 0x30, 0x23, 0x22, 0x15, 0x07, 0x5e, 0x6a, 0x72, 0x32, 0x24, 0x16, 0x08, 0x09, 0x5f, //
    0x6b, 0x33, 0x25, 0x17, 0x18, 0x0b, 0x0a, 0x60, 0x6c, 0x34, 0x35, 0x26, 0x27, 0x19, 0x0c, 0x61, //
    0x6d, 0x73, 0x28, 0x74, 0x1a, 0x0d, 0x62, 0x6e, 0x3a, 0x36, 0x1c, 0x1b, 0x75, 0x2b, 0x63, 0x76, //
    0x55, 0x56, 0x77, 0x78, 0x79, 0x7a, 0x0e, 0x7b, 0x7c, 0x4f, 0x7d, 0x4b, 0x47, 0x7e, 0x7f, 0x6f, //
    0x52, 0x53, 0x50, 0x4c, 0x4d, 0x48, 0x01, 0x45, 0x57, 0x4e, 0x51, 0x4a, 0x37, 0x49, 0x46, 0x54, //
    0x80, 0x81, 0x82, 0x41, 0x54,
];

/// Byte que espera la siguiente escritura en `0x60`.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Espera {
    #[default]
    Teclado,
    Orden,
    SalidaControlador,
    EcoTeclado,
    EcoRaton,
    Raton,
    /// Argumento de una orden del teclado o del ratón.
    ArgumentoTeclado(u8),
    ArgumentoRaton(u8),
}

struct Raton {
    habilitado: bool,
    identificador: u8,
    frecuencia: u8,
    resolucion: u8,
    escala_doble: bool,
    modo_remoto: bool,
    ultimas: [u8; 3],
    botones: u8,
}

struct Estado {
    /// Byte de órdenes del controlador.
    orden: u8,
    espera: Espera,
    /// Salida hacia el anfitrión: (byte, es del ratón).
    cola: VecDeque<(u8, bool)>,
    ultimo: u8,
    fue_orden: bool,
    explora: bool,
    juego: u8,
    raton: Raton,
}

fn raton_inicial() -> Raton {
    Raton {
        habilitado: false,
        identificador: 0,
        frecuencia: 100,
        resolucion: 2,
        escala_doble: false,
        modo_remoto: false,
        ultimas: [0; 3],
        botones: 0,
    }
}

fn estado_inicial() -> Estado {
    Estado {
        // Interrupción del teclado, sistema y traducción.
        orden: 0x45,
        espera: Espera::Teclado,
        cola: VecDeque::new(),
        ultimo: 0,
        fue_orden: false,
        explora: true,
        juego: 2,
        raton: raton_inicial(),
    }
}

impl Estado {
    fn poner(&mut self, byte: u8, raton: bool) {
        if self.cola.len() < TOPE {
            self.cola.push_back((byte, raton));
        }
    }

    fn teclado(&mut self, valor: u8) {
        match valor {
            0xFF => {
                self.explora = true;
                self.juego = 2;
                self.poner(RESPUESTA_BIEN, false);
                self.poner(0xAA, false);
            }
            0xF2 => {
                self.poner(RESPUESTA_BIEN, false);
                self.poner(0xAB, false);
                // Con traducción, el segundo byte llega convertido.
                self.poner(if self.orden & 0x40 != 0 { 0x41 } else { 0x83 }, false);
            }
            0xED | 0xF0 | 0xF3 => {
                self.espera = Espera::ArgumentoTeclado(valor);
                self.poner(RESPUESTA_BIEN, false);
            }
            0xEE => self.poner(0xEE, false),
            0xF4 => {
                self.explora = true;
                self.poner(RESPUESTA_BIEN, false);
            }
            0xF5 | 0xF6 => {
                self.explora = valor == 0xF6;
                self.poner(RESPUESTA_BIEN, false);
            }
            0xF7..=0xFD => self.poner(RESPUESTA_BIEN, false),
            _ => self.poner(0xFE, false),
        }
    }

    fn argumento_teclado(&mut self, orden: u8, valor: u8) {
        self.poner(RESPUESTA_BIEN, false);
        if orden == 0xF0 {
            if valor == 0 {
                let juego = self.juego;
                self.poner(if self.orden & 0x40 != 0 { TRADUCCION[usize::from(juego)] } else { juego }, false);
            } else {
                self.juego = valor;
            }
        }
    }

    fn al_raton(&mut self, valor: u8) {
        if !matches!(valor, 0xE8 | 0xF3 | 0xFF) {
            self.poner(RESPUESTA_BIEN, true);
        }
        let r = &mut self.raton;
        match valor {
            0xFF => {
                *r = raton_inicial();
                self.poner(RESPUESTA_BIEN, true);
                self.poner(0xAA, true);
                self.poner(0x00, true);
            }
            0xF2 => {
                let id = r.identificador;
                self.poner(id, true);
            }
            0xE8 | 0xF3 => {
                self.espera = Espera::ArgumentoRaton(valor);
                self.poner(RESPUESTA_BIEN, true);
            }
            0xF4 => r.habilitado = true,
            0xF5 => r.habilitado = false,
            0xF6 => {
                r.habilitado = false;
                r.frecuencia = 100;
                r.resolucion = 2;
                r.escala_doble = false;
            }
            0xE6 => r.escala_doble = false,
            0xE7 => r.escala_doble = true,
            0xF0 => r.modo_remoto = true,
            0xEA => r.modo_remoto = false,
            0xE9 => {
                let primero = (u8::from(r.modo_remoto) << 6)
                    | (u8::from(r.habilitado) << 5)
                    | (u8::from(r.escala_doble) << 4)
                    | ((r.botones & 1) << 2)
                    | ((r.botones & 4) >> 1)
                    | ((r.botones & 2) >> 1);
                let (res, frec) = (r.resolucion, r.frecuencia);
                self.poner(primero, true);
                self.poner(res, true);
                self.poner(frec, true);
            }
            0xEB => self.paquete(0, 0, 0),
            _ => {}
        }
    }

    fn argumento_raton(&mut self, orden: u8, valor: u8) {
        self.poner(RESPUESTA_BIEN, true);
        let r = &mut self.raton;
        if orden == 0xE8 {
            r.resolucion = valor;
        } else {
            r.frecuencia = valor;
            r.ultimas = [r.ultimas[1], r.ultimas[2], valor];
            // La secuencia 200, 100, 80 activa la rueda.
            if r.ultimas == [200, 100, 80] {
                r.identificador = 3;
            }
        }
    }

    /// Un paquete de movimiento (`dy` positivo hacia arriba).
    fn paquete(&mut self, dx: i32, dy: i32, rueda: i32) {
        let x = dx.clamp(-255, 255);
        let y = dy.clamp(-255, 255);
        let primero = 0x08 | (self.raton.botones & 7) | (u8::from(x < 0) << 4) | (u8::from(y < 0) << 5);
        let id = self.raton.identificador;
        self.poner(primero, true);
        self.poner(x as u8, true);
        self.poner(y as u8, true);
        if id == 3 {
            self.poner(rueda.clamp(-8, 7) as u8, true);
        }
    }
}

pub struct Ps2 {
    estado: Mutex<Estado>,
    irq1: LineaVirtual,
    irq12: LineaVirtual,
    mandos: Una<Arc<dyn Mandos>>,
}

impl Ps2 {
    pub fn nuevo(tejido: Arc<Interrupciones>) -> Ps2 {
        Ps2 {
            estado: Mutex::new(estado_inicial()),
            irq1: LineaVirtual::nueva(tejido.clone(), Fuente::isa(1)),
            irq12: LineaVirtual::nueva(tejido, Fuente::isa(12)),
            mandos: Una::new(),
        }
    }

    pub fn conectar(&self, mandos: Arc<dyn Mandos>) {
        let _ = self.mandos.iniciar(mandos);
    }

    /// Las líneas siguen al byte que está por leerse.
    fn lineas(&self, e: &Estado) {
        let cabeza = e.cola.front().map(|(_, raton)| *raton);
        self.irq1.nivel(cabeza == Some(false) && e.orden & 1 != 0);
        self.irq12.nivel(cabeza == Some(true) && e.orden & 2 != 0);
    }

    /// Una tecla: su código del juego 2, si es extendida (prefijo `E0`) y si se
    /// pulsa o se suelta.
    pub fn tecla(&self, codigo: u8, extendida: bool, pulsada: bool) {
        let mut e = self.estado.tomar();
        if !e.explora || e.orden & 0x10 != 0 {
            return;
        }
        if extendida {
            e.poner(0xE0, false);
        }
        if e.orden & 0x40 != 0 {
            let traducido = TRADUCCION.get(usize::from(codigo)).copied().unwrap_or(codigo);
            e.poner(traducido | if pulsada { 0 } else { 0x80 }, false);
        } else {
            if !pulsada {
                e.poner(0xF0, false);
            }
            e.poner(codigo, false);
        }
        self.lineas(&e);
    }

    /// Movimiento y botones del ratón (bit 0 izquierdo, 1 derecho, 2 central);
    /// `dy` positivo hacia arriba.
    pub fn raton(&self, dx: i32, dy: i32, rueda: i32, botones: u8) {
        let mut e = self.estado.tomar();
        e.raton.botones = botones & 7;
        if e.raton.habilitado && !e.raton.modo_remoto && e.orden & 0x20 == 0 {
            e.paquete(dx, dy, rueda);
            self.lineas(&e);
        }
    }
}

impl Isa for Ps2 {
    fn leer_puerto(&self, puerto: u16) -> u8 {
        let mut e = self.estado.tomar();
        match puerto {
            0x60 => {
                if let Some((byte, _)) = e.cola.pop_front() {
                    e.ultimo = byte;
                }
                // Un flanco nuevo por cada byte que queda.
                self.irq1.nivel(false);
                self.irq12.nivel(false);
                self.lineas(&e);
                e.ultimo
            }
            0x64 => {
                let lleno = e.cola.front();
                (u8::from(lleno.is_some()))
                    | (e.orden & 4)
                    | (u8::from(e.fue_orden) << 3)
                    | 0x10
                    | (u8::from(lleno.is_some_and(|(_, r)| *r)) << 5)
            }
            _ => 0xFF,
        }
    }

    fn escribir_puerto(&self, puerto: u16, valor: u8) {
        let mut reinicio = false;
        {
            let mut e = self.estado.tomar();
            match puerto {
                0x64 => {
                    e.fue_orden = true;
                    e.espera = Espera::Teclado;
                    match valor {
                        0x20 => {
                            let orden = e.orden;
                            e.poner(orden, false);
                        }
                        0x60 => e.espera = Espera::Orden,
                        0xA7 => e.orden |= 0x20,
                        0xA8 => e.orden &= !0x20,
                        0xA9 | 0xAB => e.poner(0x00, false),
                        0xAA => {
                            e.orden |= 4;
                            e.poner(0x55, false);
                        }
                        0xAD => e.orden |= 0x10,
                        0xAE => e.orden &= !0x10,
                        0xC0 => e.poner(0x80, false),
                        0xD0 => {
                            let salida = 0x03 | (u8::from(!e.cola.is_empty()) << 4);
                            e.poner(salida, false);
                        }
                        0xD1 => e.espera = Espera::SalidaControlador,
                        0xD2 => e.espera = Espera::EcoTeclado,
                        0xD3 => e.espera = Espera::EcoRaton,
                        0xD4 => e.espera = Espera::Raton,
                        // Pulsos en el puerto de salida: el bit 0 es RESET.
                        0xF0..=0xFF => reinicio = valor & 1 == 0,
                        _ => {}
                    }
                }
                0x60 => {
                    e.fue_orden = false;
                    match core::mem::take(&mut e.espera) {
                        Espera::Teclado => e.teclado(valor),
                        Espera::Orden => e.orden = valor,
                        Espera::SalidaControlador => reinicio = valor & 1 == 0,
                        Espera::EcoTeclado => e.poner(valor, false),
                        Espera::EcoRaton => e.poner(valor, true),
                        Espera::Raton => e.al_raton(valor),
                        Espera::ArgumentoTeclado(o) => e.argumento_teclado(o, valor),
                        Espera::ArgumentoRaton(o) => e.argumento_raton(o, valor),
                    }
                }
                _ => {}
            }
            self.lineas(&e);
        }
        if reinicio && let Some(m) = self.mandos.obtener() {
            m.pedir_reinicio();
        }
    }

    fn reiniciar_isa(&self) {
        let mut e = self.estado.tomar();
        *e = estado_inicial();
        self.lineas(&e);
    }
}
