//! Pantalla táctil resistiva de los Fujitsu Lifebook B y los Panasonic
//! Toughbook CF por PS/2. No se puede preguntar al aparato: solo se sabe por el
//! nombre del equipo ([`Puerto::equipo`]); sin él no se toma.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::entrada::{
    Capacidades, InfoAparato, InfoEje, Salida, Suceso, Superficie, boton, clase, eje,
};

use crate::panel::{self, Botones, Paquete};
use crate::{Protocolo, Puerto, orden};

/// Los de paquetes de tres bytes, de diez bits.
const TRES: [&str; 8] = [
    "FLORA-ie 55mi",
    "Lifebook B Series",
    "LifeBook B Series",
    "LIFEBOOK B Series",
    "LifeBook B2131/B2133/B2150",
    "ZEPHYR",
    "CF-18",
    "LifeBook B142",
];
/// Los de seis, de doce bits.
const SEIS: [&str; 3] = ["CF-28", "CF-29", "CF-72"];

struct Lifebook {
    seis: bool,
    paquete: Paquete,
    botones: Botones,
    tocando: bool,
}

/// Si el equipo con ese nombre lleva esta pantalla.
pub fn conocido(equipo: &str) -> bool {
    TRES.contains(&equipo) || SEIS.contains(&equipo)
}

pub fn detectar(puerto: &mut dyn Puerto) -> Result<Option<Box<dyn Protocolo>>, Fallo> {
    let Some(equipo) = puerto.equipo() else { return Ok(None) };
    let seis = SEIS.contains(&equipo.as_str());
    if !seis && !TRES.contains(&equipo.as_str()) {
        return Ok(None);
    }
    let mut l = Lifebook { seis, paquete: Paquete::default(), botones: Botones::default(), tocando: false };
    l.reiniciar(puerto)?;
    Ok(Some(Box::new(l)))
}

impl Lifebook {
    fn procesar(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        // Con el bit 3 es un paquete relativo del puntero que comparte puerto.
        if b[0] & 0x08 != 0 {
            panel::relativo(aparato, [b[0], b[1], b[2]], &mut self.botones, 0, salida);
            return;
        }
        let (x, y) = if self.seis {
            (
                i32::from(b[1] & 0x3f) << 6 | i32::from(b[2] & 0x3f),
                4096 - (i32::from(b[4] & 0x3f) << 6 | i32::from(b[5] & 0x3f)),
            )
        } else {
            (
                i32::from(b[1]) | i32::from(b[0] & 0x30) << 4,
                1024 - (i32::from(b[2]) | i32::from(b[0] & 0xc0) << 2),
            )
        };
        let toca = b[0] & 0x04 != 0;
        if toca || self.tocando {
            salida.push((aparato, Suceso::Posicion { x, y }));
        }
        if toca != self.tocando {
            self.tocando = toca;
            salida.push((aparato, Suceso::Boton { codigo: boton::IZQUIERDO, presionado: toca }));
        }
    }
}

impl Protocolo for Lifebook {
    fn aparato(&self) -> InfoAparato {
        let maximo = if self.seis { 4096 } else { 1024 };
        let eje_ = |e| InfoEje { eje: e, minimo: 0, maximo, zona_muerta: 0, resolucion: 0 };
        InfoAparato {
            clase: clase::PANTALLA | clase::RATON,
            nombre: String::from("pantalla táctil Lifebook"),
            capacidades: Capacidades {
                botones: Vec::from([boton::IZQUIERDO, boton::DERECHO]),
                superficie: Some(Superficie { x: eje_(eje::X), y: eje_(eje::Y) }),
                ..Capacidades::default()
            },
            ..InfoAparato::default()
        }
    }

    fn byte(&mut self, byte: u8, aparato: u16, salida: &mut Salida) {
        let n = self.paquete.agregar(byte);
        if n == 0 {
            return;
        }
        let b = self.paquete.b;
        let relativo = b[0] & 0x08 != 0;
        let largo = if relativo || !self.seis { 3 } else { 6 };
        if largo == 6 {
            let par = |v: u8| (v & 0x30) << 2 == v & 0xc0;
            let vale = match n {
                1 => b[0] & 0xf8 == 0,
                3 => par(b[2]),
                4 => b[3] & 0xf8 == 0xc0,
                5 => b[4] & 0xc0 == b[2] & 0xc0,
                6 => par(b[5]) && b[5] & 0xc0 == b[1] & 0xc0,
                _ => true,
            };
            if !vale {
                self.paquete.vaciar();
                return;
            }
        }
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
        self.tocando = false;
        // La salida absoluta se enciende con una resolución fuera de rango, que
        // el aparato puede rechazar aunque la atienda.
        let _ = puerto.orden(orden::RESOLUCION, &[if self.seis { 8 } else { 7 }], &mut []);
        Ok(())
    }
}
