//! El protocolo estándar de los punteros PS/2: ratón de tres botones, el de
//! rueda (IntelliMouse) y el de cinco botones y dos ruedas (Explorer). También
//! lo hablan los paneles cuando no se usa su protocolo propio.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::entrada::{Ajuste, Capacidades, InfoAparato, PASOS_RUEDA, Salida, Suceso, boton, clase};

use crate::{Protocolo, Puerto, orden};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tipo {
    Simple,
    /// Cuarto byte: la rueda.
    Rueda,
    /// Cuarto byte: ruedas y dos botones más.
    Explorer,
}

pub struct Estandar {
    tipo: Tipo,
    paquete: [u8; 4],
    n: usize,
    botones: u8,
}

/// Informes por segundo al empezar, y 8 cuentas por milímetro (200 ppp).
const FRECUENCIA: u8 = 100;
const RESOLUCION: u8 = 3;

/// Averigua qué estándar habla (los saltos de frecuencia que encienden cada
/// extensión) y lo configura.
pub fn detectar(puerto: &mut dyn Puerto) -> Result<Box<dyn Protocolo>, Fallo> {
    let mut r = Estandar { tipo: Tipo::Simple, paquete: [0; 4], n: 0, botones: 0 };
    r.reiniciar(puerto)?;
    Ok(Box::new(r))
}

fn frecuencias(puerto: &mut dyn Puerto, cuales: [u8; 3]) -> Result<(), Fallo> {
    for f in cuales {
        puerto.orden(orden::FRECUENCIA, &[f], &mut [])?;
    }
    Ok(())
}

fn identificar(puerto: &mut dyn Puerto) -> Result<u8, Fallo> {
    let mut id = [0u8];
    puerto.orden(orden::IDENTIFICAR, &[], &mut id)?;
    Ok(id[0])
}

impl Protocolo for Estandar {
    fn aparato(&self) -> InfoAparato {
        let mut botones: Vec<u16> = [boton::IZQUIERDO, boton::DERECHO, boton::MEDIO].into();
        if self.tipo == Tipo::Explorer {
            botones.extend_from_slice(&[boton::ATRAS, boton::ADELANTE]);
        }
        InfoAparato {
            clase: clase::RATON,
            nombre: String::from(match self.tipo {
                Tipo::Simple => "ratón PS/2",
                Tipo::Rueda => "ratón PS/2 con rueda",
                Tipo::Explorer => "ratón PS/2 de cinco botones",
            }),
            capacidades: Capacidades { botones, ..Capacidades::default() },
            ..InfoAparato::default()
        }
    }

    fn byte(&mut self, byte: u8, aparato: u16, salida: &mut Salida) {
        // El bit 3 del primero va siempre puesto: sin él no es el principio.
        if self.n == 0 && byte & 0x08 == 0 {
            return;
        }
        self.paquete[self.n & 3] = byte;
        self.n += 1;
        if self.n < if self.tipo == Tipo::Simple { 3 } else { 4 } {
            return;
        }
        self.n = 0;
        let [b0, b1, b2, b3] = self.paquete;

        let mut botones = b0 & 0x07;
        let (mut vertical, mut horizontal) = (0i32, 0i32);
        match self.tipo {
            Tipo::Simple => {}
            Tipo::Rueda => vertical = -i32::from(b3 as i8),
            Tipo::Explorer => {
                // Seis bits con signo en los modos de dos ruedas; cuatro y dos
                // botones en el normal.
                let seis = (i32::from(b3 & 0x3f) << 26) >> 26;
                match b3 & 0xc0 {
                    0x80 => vertical = -seis,
                    0x40 => horizontal = -seis,
                    _ => {
                        vertical = -((i32::from(b3 & 0x0f) << 28) >> 28);
                        botones |= (b3 & 0x30) >> 1;
                    }
                }
            }
        }
        // Izquierdo, derecho, medio, atrás y adelante, en el orden de sus bits.
        for (bit, codigo) in [boton::IZQUIERDO, boton::DERECHO, boton::MEDIO, boton::ATRAS, boton::ADELANTE].into_iter().enumerate() {
            let (antes, ahora) = (self.botones >> bit & 1, botones >> bit & 1);
            if antes != ahora {
                salida.push((aparato, Suceso::Boton { codigo, presionado: ahora != 0 }));
            }
        }
        self.botones = botones;
        // Nueve bits con signo (el noveno en el primer byte); con
        // desbordamiento (bits 6 y 7) el número no vale.
        let eje = |bajo: u8, signo: u8| if bajo == 0 { 0 } else { i32::from(bajo) - if b0 & signo != 0 { 0x100 } else { 0 } };
        let (dx, dy) = if b0 & 0xc0 != 0 { (0, 0) } else { (eje(b1, 0x10), eje(b2, 0x20)) };
        if dx != 0 || dy != 0 {
            // PS/2 cuenta hacia arriba; la familia, hacia abajo.
            salida.push((aparato, Suceso::Movimiento { dx, dy: -dy }));
        }
        if vertical != 0 || horizontal != 0 {
            let (vertical, horizontal) = (vertical * PASOS_RUEDA, horizontal * PASOS_RUEDA);
            salida.push((aparato, Suceso::Rueda { vertical, horizontal }));
        }
    }

    fn al_principio(&self) -> bool {
        self.n == 0
    }

    fn cortar(&mut self) {
        self.n = 0;
    }

    fn reiniciar(&mut self, puerto: &mut dyn Puerto) -> Result<(), Fallo> {
        self.n = 0;
        self.botones = 0;
        self.tipo = Tipo::Simple;
        frecuencias(puerto, [200, 100, 80])?;
        if identificar(puerto)? == 3 {
            self.tipo = Tipo::Rueda;
            frecuencias(puerto, [200, 200, 80])?;
            if identificar(puerto)? == 4 {
                self.tipo = Tipo::Explorer;
                // Enciende la rueda horizontal.
                frecuencias(puerto, [200, 80, 40])?;
            }
        }
        puerto.orden(orden::FRECUENCIA, &[FRECUENCIA], &mut [])?;
        puerto.orden(orden::RESOLUCION, &[RESOLUCION], &mut [])?;
        puerto.orden(orden::ESCALA_1_A_1, &[], &mut [])
    }

    fn ajustar(&mut self, puerto: &mut dyn Puerto, ajuste: Ajuste) -> Result<(), Fallo> {
        match ajuste {
            Ajuste::Frecuencia(f) => {
                let f = [10u8, 20, 40, 60, 80, 100, 200].into_iter().rfind(|v| u16::from(*v) <= f).unwrap_or(10);
                puerto.orden(orden::FRECUENCIA, &[f], &mut [])
            }
            // 25, 50, 100 o 200 cuentas por pulgada.
            Ajuste::Resolucion(ppp) => {
                let r = match ppp {
                    0..50 => 0,
                    50..100 => 1,
                    100..200 => 2,
                    _ => 3,
                };
                puerto.orden(orden::RESOLUCION, &[r], &mut [])
            }
            _ => Err(Fallo::no_soportado("ese ajuste en un ratón PS/2")),
        }
    }
}
