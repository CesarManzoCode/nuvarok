//! Paneles Cypress PS/2: órdenes codificadas en cuatro pares de bits y
//! paquetes absolutos de largo variable según los dedos.

use alloc::boxed::Box;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::entrada::{InfoAparato, Salida, boton};

use crate::panel::{self, Botones, Ficha, Limites, Paquete, Punto, Seguidor};
use crate::{Protocolo, Puerto, orden};

const IDENTIDAD: u8 = 0x00;
const MEDIDAS: u8 = 0x01;
const ABSOLUTO_CON_PRESION: u8 = 0x11;

/// Manda una orden propia (cuatro parejas de bits, la baja primero) y lee la
/// respuesta.
fn propia(p: &mut dyn Puerto, cual: u8, respuesta: &mut [u8]) -> Result<(), Fallo> {
    for corrimiento in [0u8, 2, 4, 6] {
        p.orden(orden::RESOLUCION, &[cual >> corrimiento & 3], &mut [])?;
    }
    p.orden(orden::ESTADO, &[], respuesta)
}

struct Cypress {
    limites: Limites,
    paquete: Paquete,
    botones: Botones,
    dedos: Seguidor,
}

fn identidad(p: &mut dyn Puerto) -> Result<Option<u8>, Fallo> {
    let mut r = [0u8; 3];
    propia(p, IDENTIDAD, &mut r)?;
    Ok((r[0] == 0x33 && r[1] == 0xcc).then_some(r[2]))
}

pub fn detectar(puerto: &mut dyn Puerto) -> Result<Option<Box<dyn Protocolo>>, Fallo> {
    if identidad(puerto)?.is_none() {
        return Ok(None);
    }
    let mut c = Cypress { limites: Limites::default(), paquete: Paquete::default(), botones: Botones::default(), dedos: Seguidor::default() };
    c.reiniciar(puerto)?;
    Ok(Some(Box::new(c)))
}

impl Cypress {
    /// Cuántos dedos dice la cabecera.
    fn cuenta(cabecera: u8) -> usize {
        let n = usize::from(cabecera >> 6);
        if n == 1 {
            1
        } else if cabecera & 0x20 != 0 {
            match n {
                0 => 4,
                2 => 5,
                _ => 0,
            }
        } else {
            n
        }
    }

    fn procesar(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        let vacio = b[0] & 0xfc == 0;
        let n = if vacio { 0 } else { Self::cuenta(b[0]) };
        // Un golpe de varios dedos que reconoce el firmware no es un clic.
        let golpe = b[0] & 0x04 != 0;
        self.botones.tres(aparato, b[0] & 1 != 0 && !golpe, b[0] & 2 != 0, false, salida);
        let primero = Punto {
            x: i32::from(b[1] & 0x70) << 4 | i32::from(b[2]),
            y: i32::from(b[1] & 0x07) << 8 | i32::from(b[3]),
            presion: u16::from(b[4]) * 257,
            ..Punto::default()
        };
        let mut puntos = [primero; panel::DEDOS];
        // Solo con dos dedos el paquete trae la segunda posición.
        if n == 2 {
            puntos[1] = Punto {
                x: i32::from(b[5] & 0xf0) << 4 | i32::from(b[6]),
                y: i32::from(b[5] & 0x0f) << 8 | i32::from(b[7]),
                ..primero
            };
        }
        self.dedos.informar(aparato, &puntos[..n.min(panel::DEDOS)], salida);
    }
}

impl Protocolo for Cypress {
    fn aparato(&self) -> InfoAparato {
        panel::aparato(&Ficha {
            nombre: "panel Cypress",
            limites: self.limites,
            contactos: panel::DEDOS as u8,
            clickpad: true,
            presion: true,
            tamano: false,
            con_puntero: false,
            botones: &Vec::from([boton::IZQUIERDO, boton::DERECHO]),
        })
    }

    fn byte(&mut self, byte: u8, aparato: u16, salida: &mut Salida) {
        // El bit 3 de la cabecera va apagado en los paquetes absolutos.
        if self.paquete.n == 0 && byte & 0x08 != 0 {
            return;
        }
        let n = self.paquete.agregar(byte);
        let cabecera = self.paquete.b[0];
        // Sin dedos el paquete es solo la cabecera.
        let largo = if cabecera & 0xfc == 0 {
            1
        } else if Self::cuenta(cabecera) == 2 {
            8
        } else {
            5
        };
        if n >= largo {
            self.paquete.vaciar();
            self.procesar(aparato, salida);
        }
    }

    fn al_principio(&self) -> bool {
        self.paquete.n == 0
    }

    fn cortar(&mut self) {
        self.paquete.vaciar();
    }

    fn reiniciar(&mut self, puerto: &mut dyn Puerto) -> Result<(), Fallo> {
        self.paquete.vaciar();
        self.botones.olvidar();
        self.dedos.olvidar();
        let Some(version) = identidad(puerto)? else {
            return Err(Fallo::protocolo("el panel ya no se identifica como Cypress"));
        };
        // Medidas del modelo de referencia: 97 × 59 mm.
        let (mut x, mut y) = (1600, 900);
        if version & 0x80 != 0 && version & 0x7f < 11 {
            let mut m = [0u8; 8];
            propia(puerto, MEDIDAS, &mut m)?;
            let (mx, my) = (i32::from(u16::from_le_bytes([m[0], m[1]])), i32::from(u16::from_le_bytes([m[2], m[3]])));
            if mx >= 97 && my >= 59 {
                (x, y) = (mx, my);
            }
        }
        self.limites = Limites { x_min: 0, x_max: x, y_min: 0, y_max: y, x_res: x / 97, y_res: y / 59 };
        propia(puerto, ABSOLUTO_CON_PRESION, &mut [0u8; 3])
    }
}
