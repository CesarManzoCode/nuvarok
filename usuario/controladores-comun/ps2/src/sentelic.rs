//! Sentelic Finger Sensing Pad: registros por órdenes trucadas, paquetes
//! relativos de cuatro bytes y, desde el STL3888 C0, posiciones absolutas de
//! hasta dos dedos.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::entrada::{InfoAparato, PASOS_RUEDA, Salida, Suceso, boton};

use crate::panel::{self, Botones, Ficha, Limites, Paquete, Punto, Seguidor};
use crate::{Protocolo, Puerto, orden};

const REG_APARATO: u8 = 0x00;
const REG_VERSION: u8 = 0x01;
/// Salida absoluta de los Cx y Dx.
const REG_ABSOLUTO: u8 = 0x90;
const REG_SISTEMA5: u8 = 0x40;
/// Un dedo, dos dedos, aviso al levantar y continuo.
const ABSOLUTO: u8 = 0x1d;
const VERSION_C0: u8 = 0xe0;

/// Los valores que el aparato confundiría con una frecuencia van cambiados de
/// mitades, y los que confundiría con una orden, negados.
fn disfrazar(v: u8, normal: u8, negado: u8, cambiado: u8) -> (u8, u8) {
    if matches!(v, 0xe9 | 0xee | 0xf2 | 0xff) {
        (negado, !v)
    } else if matches!(v, 10 | 20 | 40 | 60 | 80 | 100 | 200) {
        (cambiado, v.rotate_left(4))
    } else {
        (normal, v)
    }
}

fn leer(p: &mut dyn Puerto, registro: u8) -> Result<u8, Fallo> {
    p.orden(orden::FRECUENCIA, &[], &mut [])?;
    // El aparato rechaza estos dos a propósito.
    p.crudo(0x66)?;
    p.crudo(0x88)?;
    p.orden(orden::FRECUENCIA, &[], &mut [])?;
    let (marca, valor) = disfrazar(registro, 0x66, 0x68, 0xcc);
    p.crudo(marca)?;
    p.crudo(valor)?;
    let mut r = [0u8; 3];
    p.orden(orden::ESTADO, &[], &mut r)?;
    Ok(r[2])
}

fn escribir(p: &mut dyn Puerto, registro: u8, valor: u8) -> Result<(), Fallo> {
    p.orden(orden::FRECUENCIA, &[], &mut [])?;
    let (marca, v) = disfrazar(registro, 0x55, 0x74, 0x77);
    p.crudo(marca)?;
    p.crudo(v)?;
    p.orden(orden::FRECUENCIA, &[], &mut [])?;
    let (marca, v) = disfrazar(valor, 0x33, 0x47, 0x44);
    p.crudo(marca)?;
    p.crudo(v)?;
    Ok(())
}

#[derive(Default)]
struct Fsp {
    version: u8,
    paquete: Paquete,
    botones: Botones,
    seguidor: Seguidor,
    /// Los dos dedos de los paquetes de varios.
    dedos: [Option<Punto>; 2],
}

pub fn detectar(puerto: &mut dyn Puerto) -> Result<Option<Box<dyn Protocolo>>, Fallo> {
    // Un ratón cualquiera rechaza estos bytes: no es un fallo.
    if !matches!(leer(puerto, REG_APARATO), Ok(0x01)) {
        return Ok(None);
    }
    let mut f = Fsp::default();
    f.reiniciar(puerto)?;
    Ok(Some(Box::new(f)))
}

impl Fsp {
    fn absoluto(&self) -> bool {
        self.version >= VERSION_C0
    }

    fn procesar(&mut self, aparato: u16, salida: &mut Salida) {
        let mut b = self.paquete.b;
        match b[0] >> 6 {
            1 => {
                // Ruido al levantar el dedo.
                if matches!(b[0], 0x48 | 0x49) && b[1] == 0 && b[2] == 0 {
                    b[3] &= 0xf0;
                }
                let punto = Punto {
                    x: i32::from(b[1]) << 2 | i32::from(b[3] >> 2 & 3),
                    y: i32::from(b[2]) << 2 | i32::from(b[3] & 3),
                    presion: 0x8000,
                    ..Punto::default()
                };
                let varios = b[0] & 0x20 != 0;
                if varios {
                    let i = usize::from(b[0] & 0x04 != 0);
                    self.dedos[i] = (punto.x != 0 && punto.y != 0).then_some(punto);
                } else {
                    // En los de un dedo, el izquierdo sin botón físico es un toque.
                    if b[0] & 0x11 == 0x01 {
                        b[0] &= !0x01;
                    }
                    self.dedos = [(punto.x != 0 && punto.y != 0).then_some(punto), None];
                }
                self.botones.tres(aparato, b[0] & 1 != 0, b[0] & 2 != 0, false, salida);
                let puntos: Vec<Punto> = self.dedos.iter().flatten().copied().collect();
                self.seguidor.informar(aparato, &puntos, salida);
            }
            2 => {}
            tipo => {
                // En el tipo 3 el izquierdo es un toque sobre el panel.
                if tipo == 3 {
                    b[0] &= !0x01;
                }
                let ruedas = b[3];
                let vertical = if ruedas & 2 != 0 { 1 } else if ruedas & 1 != 0 { -1 } else { 0 };
                let horizontal = i32::from(ruedas >> 3 & 1) - i32::from(ruedas >> 2 & 1);
                panel::relativo(aparato, [b[0] & 0x37, b[1], b[2]], &mut self.botones, 0, salida);
                if vertical != 0 || horizontal != 0 {
                    let (vertical, horizontal) = (vertical * PASOS_RUEDA, horizontal * PASOS_RUEDA);
                    salida.push((aparato, Suceso::Rueda { vertical, horizontal }));
                }
            }
        }
    }
}

impl Protocolo for Fsp {
    fn aparato(&self) -> InfoAparato {
        let (limites, contactos) = if self.absoluto() {
            // 16 y 12 líneas de 64 cuentas menos 57.
            (Limites { x_min: 0, x_max: 967, y_min: 0, y_max: 711, x_res: 0, y_res: 0 }, 2)
        } else {
            (Limites::default(), 0)
        };
        let mut a = panel::aparato(&Ficha {
            nombre: "panel Sentelic",
            limites,
            contactos,
            clickpad: false,
            presion: false,
            tamano: false,
            con_puntero: !self.absoluto(),
            botones: &[boton::IZQUIERDO, boton::DERECHO, boton::MEDIO],
        });
        if !self.absoluto() {
            a.clase = controlador::familias::entrada::clase::RATON;
            a.capacidades.superficie = None;
        }
        a
    }

    fn byte(&mut self, byte: u8, aparato: u16, salida: &mut Salida) {
        if self.paquete.agregar(byte) < 4 {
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
        *self = Fsp::default();
        self.version = leer(puerto, REG_VERSION)?;
        // Paquetes de cuatro bytes: el saludo de ratón con ruedas y botones.
        for f in [200, 200, 80] {
            puerto.orden(orden::FRECUENCIA, &[f], &mut [])?;
        }
        let mut id = [0u8];
        puerto.orden(orden::IDENTIFICAR, &[], &mut id)?;
        if id[0] != 4 {
            return Err(Fallo::protocolo(format!("el panel Sentelic no dio paquetes de cuatro bytes (identificador {})", id[0])));
        }
        if self.absoluto() {
            escribir(puerto, REG_ABSOLUTO, ABSOLUTO)
        } else {
            // Sin modos de ruedas ampliados ni absoluto.
            let v = leer(puerto, REG_SISTEMA5)?;
            escribir(puerto, REG_SISTEMA5, v & !(0x04 | 0x08 | 0x20 | 0x40))
        }
    }
}
