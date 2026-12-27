//! TrackPoint y sus compatibles (IBM, ALPS, Elan, NXP, Synaptics…): se
//! reconocen con `E1`, informan como un ratón de tres botones y tienen órdenes
//! propias (`E2`) para su memoria.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::entrada::{Ajuste, Capacidades, InfoAparato, Salida, boton, clase};

use crate::panel::{self, Botones, Paquete};
use crate::{Protocolo, Puerto, orden};

const ORDEN: u8 = 0xe2;
const LEER_IDENTIDAD: u8 = 0xe1;
const REINICIO_DE_FABRICA: u8 = 0x7f;
const ESCRIBIR_MEMORIA: u8 = 0x81;
const SENSIBILIDAD: u8 = 0x4a;
/// Las variantes conocidas van de 1 (IBM) a 7.
const IBM: u8 = 1;

struct Trackpoint {
    variante: u8,
    firmware: u8,
    paquete: Paquete,
    botones: Botones,
}

fn identidad(p: &mut dyn Puerto) -> Option<(u8, u8)> {
    let mut r = [0u8; 2];
    // Un ratón rechaza la orden: no es un fallo.
    p.orden(LEER_IDENTIDAD, &[], &mut r).ok()?;
    (1..=7).contains(&r[0]).then_some((r[0], r[1]))
}

pub fn detectar(puerto: &mut dyn Puerto) -> Result<Option<Box<dyn Protocolo>>, Fallo> {
    let Some((variante, firmware)) = identidad(puerto) else { return Ok(None) };
    let mut t = Trackpoint { variante, firmware, paquete: Paquete::default(), botones: Botones::default() };
    t.reiniciar(puerto)?;
    Ok(Some(Box::new(t)))
}

impl Protocolo for Trackpoint {
    fn aparato(&self) -> InfoAparato {
        InfoAparato {
            clase: clase::RATON,
            nombre: format!("TrackPoint (variante {}, firmware {:#04x})", self.variante, self.firmware),
            capacidades: Capacidades {
                botones: Vec::from([boton::IZQUIERDO, boton::DERECHO, boton::MEDIO]),
                ..Capacidades::default()
            },
            ..InfoAparato::default()
        }
    }

    fn byte(&mut self, byte: u8, aparato: u16, salida: &mut Salida) {
        if self.paquete.n == 0 && byte & 0x08 == 0 {
            return;
        }
        if self.paquete.agregar(byte) < 3 {
            return;
        }
        self.paquete.vaciar();
        let b = self.paquete.b;
        panel::relativo(aparato, [b[0], b[1], b[2]], &mut self.botones, 0, salida);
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
        if self.variante == IBM {
            // Sus valores de fábrica; contesta `AA 00`.
            let mut r = [0u8; 2];
            puerto.orden(ORDEN, &[REINICIO_DE_FABRICA], &mut r)?;
            if r != [0xaa, 0x00] {
                return Err(Fallo::protocolo(format!("el TrackPoint contestó {:02x?} a su reinicio", r)));
            }
        }
        puerto.orden(orden::ESCALA_1_A_1, &[], &mut [])
    }

    /// La resolución se toma como sensibilidad (128 es la de fábrica, 400 ppp).
    fn ajustar(&mut self, puerto: &mut dyn Puerto, ajuste: Ajuste) -> Result<(), Fallo> {
        let Ajuste::Resolucion(ppp) = ajuste else {
            return Err(Fallo::no_soportado("ese ajuste en un TrackPoint"));
        };
        let valor = (u32::from(ppp) * 128 / 400).clamp(1, 255) as u8;
        puerto.orden(ORDEN, &[ESCRIBIR_MEMORIA, SENSIBILIDAD, valor], &mut [])
    }
}
