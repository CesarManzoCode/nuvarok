//! Paneles FocalTech: solo se reconocen por sus identificadores del firmware
//! (`FLT0101` a `FLT0103`). Un paquete dice qué dedos hay, otro la posición
//! absoluta de uno y otro cuánto se movieron hasta dos.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::entrada::{Contacto, InfoAparato, Salida, Suceso, boton};

use crate::panel::{self, Botones, Ficha, Limites, Paquete};
use crate::{Protocolo, Puerto, orden};

const IDENTIFICADORES: [&str; 3] = ["FLT0101", "FLT0102", "FLT0103"];
/// La orden de cambio de protocolo, con su argumento.
const CAMBIAR: u8 = 0xf8;
const DEDOS_FT: usize = 5;

#[derive(Clone, Copy, Default)]
struct Dedo {
    activo: bool,
    /// Ya se sabe dónde está.
    valido: bool,
    x: i32,
    y: i32,
}

#[derive(Default)]
struct Focaltech {
    x_max: i32,
    y_max: i32,
    paquete: Paquete,
    botones: Botones,
    dedos: [Dedo; DEDOS_FT],
    habia: bool,
}

pub fn detectar(puerto: &mut dyn Puerto) -> Result<Option<Box<dyn Protocolo>>, Fallo> {
    if !puerto.identificadores().iter().any(|i| IDENTIFICADORES.contains(&i.as_str())) {
        return Ok(None);
    }
    let mut f = Focaltech::default();
    f.reiniciar(puerto)?;
    Ok(Some(Box::new(f)))
}

impl Focaltech {
    fn procesar(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        let apretado = match b[0] & 0x0f {
            // Qué dedos están puestos.
            0x3 => {
                for (i, d) in self.dedos.iter_mut().enumerate() {
                    d.activo = b[1] >> i & 1 != 0;
                    d.valido &= d.activo;
                }
                b[0] >> 4 & 1 != 0
            }
            // Posición de uno.
            0x6 => {
                let Some(d) = usize::from(b[1] >> 4).checked_sub(1).and_then(|i| self.dedos.get_mut(i)) else { return };
                d.x = i32::from(b[1] & 0x0f) << 8 | i32::from(b[2]);
                d.y = i32::from(b[3]) << 8 | i32::from(b[4]);
                d.valido = true;
                b[0] >> 4 & 1 != 0
            }
            // Desplazamientos; el número 0 es «ninguno».
            0x9 => {
                for (quien, dx, dy) in [(b[0] >> 4 & 7, b[1], b[2]), (b[3] >> 4 & 7, b[4], b[5])] {
                    let Some(d) = usize::from(quien).checked_sub(1).and_then(|i| self.dedos.get_mut(i)) else { continue };
                    d.x = d.x.saturating_add(i32::from(dx as i8));
                    d.y = d.y.saturating_add(i32::from(dy as i8));
                }
                b[0] >> 7 != 0
            }
            _ => return,
        };
        self.botones.poner(aparato, 0, boton::IZQUIERDO, apretado, salida);
        let mut lista = Vec::new();
        for (i, d) in self.dedos.iter_mut().enumerate() {
            if d.activo && d.valido {
                d.x = d.x.clamp(0, self.x_max);
                d.y = d.y.clamp(0, self.y_max);
                // Cuenta desde abajo.
                lista.push(Contacto { id: i as u32, x: d.x, y: self.y_max - d.y, tocando: true, confianza: true, ..Contacto::default() });
            }
        }
        if !lista.is_empty() || self.habia {
            self.habia = !lista.is_empty();
            salida.push((aparato, Suceso::Contactos { dedos: lista, reloj_us: None }));
        }
    }
}

impl Protocolo for Focaltech {
    fn aparato(&self) -> InfoAparato {
        panel::aparato(&Ficha {
            nombre: "panel FocalTech",
            limites: Limites { x_min: 0, x_max: self.x_max, y_min: 0, y_max: self.y_max, x_res: 0, y_res: 0 },
            contactos: DEDOS_FT as u8,
            clickpad: true,
            presion: false,
            tamano: false,
            con_puntero: false,
            botones: &[boton::IZQUIERDO],
        })
    }

    fn byte(&mut self, byte: u8, aparato: u16, salida: &mut Salida) {
        if self.paquete.n == 0 && !matches!(byte & 0x0f, 0x3 | 0x6 | 0x9) {
            return;
        }
        if self.paquete.agregar(byte) < 6 {
            return;
        }
        self.paquete.vaciar();
        self.procesar(aparato, salida);
    }

    fn al_principio(&self) -> bool {
        self.paquete.n == 0
    }

    fn cortar(&mut self) {
        self.paquete.vaciar();
    }

    fn reiniciar(&mut self, puerto: &mut dyn Puerto) -> Result<(), Fallo> {
        *self = Focaltech::default();
        puerto.orden(orden::REINICIAR, &[], &mut [0; 2])?;
        // Tamaño: registro 2.
        puerto.orden(orden::ESCALA_1_A_1, &[], &mut [])?;
        for v in [0, 0, 0, 2] {
            puerto.orden(orden::RESOLUCION, &[v], &mut [])?;
        }
        let mut r = [0u8; 3];
        puerto.orden(orden::ESTADO, &[], &mut r)?;
        (self.x_max, self.y_max) = (i32::from(r[1]) * 128, i32::from(r[2]) * 128);
        if self.x_max == 0 || self.y_max == 0 {
            return Err(Fallo::protocolo(format!("el panel FocalTech dio un tamaño nulo: {:02x?}", r)));
        }
        for v in [0, 0, 0, 1] {
            puerto.orden(CAMBIAR, &[v], &mut [])?;
        }
        puerto.orden(orden::ESCALA_1_A_1, &[], &mut [])
    }
}
