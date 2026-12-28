//! Emparejar y olvidar aparatos en un receptor, y SmartShift. Unifying,
//! Lightspeed y Nano abren una cerradura; Bolt descubre y luego empareja.

use alloc::format;
use alloc::string::String;

use controlador::familias::entrada::{Ajuste, Cambios};
use controlador::{Causa, Fallo};
use hid::Transporte;

use crate::hidpp::{CORTO, F_EMBRAGUE, F_EMBRAGUE_2, LARGO, Logitech, PONER_REGISTRO, PROPIO, Para, Pedido};

/// Escritura de un registro largo de HID++ 1.0.
const PONER_LARGO: u8 = 0x82;
const REG_EMPAREJAR: u8 = 0xb2;
const REG_DESCUBRIR: u8 = 0xc0;
/// El registro 0x2C1 de Bolt.
const REG_BOLT: u8 = 0xc1;

const ABRIR: u8 = 0x01;
const CERRAR: u8 = 0x02;
const OLVIDAR: u8 = 0x03;

pub const AVISO_CERRADURA: u8 = 0x4a;
pub const AVISO_CLAVE: u8 = 0x4d;
pub const AVISO_HALLADO: u8 = 0x4f;
pub const AVISO_DESCUBRIMIENTO: u8 = 0x53;
pub const AVISO_EMPAREJADO: u8 = 0x54;

/// El número de aparato de entrada del receptor mismo.
pub const ID_RECEPTOR: u16 = 0;
const TECLADO: u8 = 0x01;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Receptor {
    Unifying,
    Bolt,
    Lightspeed,
    /// Con `olvida` en falso: solo se le puede emparejar encima.
    Nano,
}

impl Receptor {
    pub fn de(producto: u16) -> Receptor {
        match producto {
            0xc548 => Receptor::Bolt,
            0xc52b | 0xc532 => Receptor::Unifying,
            0xc518 | 0xc51a | 0xc51b | 0xc521 | 0xc525 | 0xc526 | 0xc52e | 0xc52f | 0xc531 | 0xc534 | 0xc535 | 0xc537 => {
                Receptor::Nano
            }
            _ => Receptor::Lightspeed,
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Receptor::Unifying => "receptor Logitech Unifying",
            Receptor::Bolt => "receptor Logitech Bolt",
            Receptor::Lightspeed => "receptor Logitech Lightspeed",
            Receptor::Nano => "receptor Logitech Nano",
        }
    }
}

/// Lo que Bolt va diciendo del aparato que encontró.
#[derive(Default)]
pub struct Hallazgo {
    pub buscando: bool,
    contador: Option<u16>,
    clase: u8,
    direccion: Option<[u8; 6]>,
    autenticacion: u8,
}

impl Logitech {
    fn receptor(&self) -> Result<Receptor, Fallo> {
        if self.directo() {
            return Err(Fallo::no_soportado("emparejar: este aparato no es un receptor"));
        }
        Ok(Receptor::de(self.datos.producto))
    }

    fn emparejar(&mut self, segundos: u16) -> Result<(), Fallo> {
        let receptor = self.receptor()?;
        let plazo = segundos.min(255) as u8;
        let accion = if segundos == 0 { CERRAR } else { ABRIR };
        self.hallazgo = Default::default();
        let pedido = if receptor == Receptor::Bolt {
            self.hallazgo.buscando = segundos != 0;
            Pedido::registro(PROPIO, Para::Emparejar, PONER_REGISTRO, REG_DESCUBRIR, &[plazo, accion])
        } else {
            Pedido::registro(PROPIO, Para::Emparejar, PONER_REGISTRO, REG_EMPAREJAR, &[accion, 0, plazo])
        };
        self.pedir(pedido);
        Ok(())
    }

    fn desemparejar(&mut self, aparato: u16) -> Result<(), Fallo> {
        let receptor = self.receptor()?;
        let puesto = u8::try_from(aparato).unwrap_or(0);
        if puesto == 0 || self.puesto(puesto).is_none_or(|p| !p.conectado) {
            return Err(Fallo::nuevo(Causa::Argumento, "se desempareja un aparato del receptor, no el receptor"));
        }
        let pedido = match receptor {
            Receptor::Nano => {
                return Err(Fallo::no_soportado("olvidar en un receptor Nano: emparejar otro lo reemplaza"));
            }
            Receptor::Bolt => {
                Pedido::armar(PROPIO, Para::Desemparejar, LARGO, PONER_LARGO, REG_BOLT, &[OLVIDAR, puesto])
            }
            _ => Pedido::armar(PROPIO, Para::Desemparejar, CORTO, PONER_REGISTRO, REG_EMPAREJAR, &[OLVIDAR, puesto]),
        };
        self.pedir(pedido);
        Ok(())
    }

    /// La rueda que se suelta sola: 0 siempre libre, 255 siempre con muescas.
    fn embrague(&mut self, aparato: u16, valor: u16) -> Result<(), Fallo> {
        let indice = if self.directo() { PROPIO } else { u8::try_from(aparato).unwrap_or(0) };
        let Some(p) = self.puesto(indice) else {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay tal aparato"));
        };
        // La mejorada escribe con la función 2; la primera, con la 1.
        let (funcion, escribir) = match (p.indices[F_EMBRAGUE_2], p.indices[F_EMBRAGUE]) {
            (Some(f), _) => (f, 2),
            (None, Some(f)) => (f, 1),
            _ => return Err(Fallo::no_soportado("SmartShift en este aparato")),
        };
        // Modo 1: libre. Modo 2: con muescas hasta la velocidad dada.
        let params = match valor {
            0 => [1, 0, 0],
            1..50 => [2, valor as u8, 0],
            _ => [2, 255, 0],
        };
        self.pedir(Pedido::funcion(indice, Para::Nada, funcion, escribir, &params));
        Ok(())
    }

    pub fn ajuste_propio(&mut self, t: &mut dyn Transporte, aparato: u16, ajuste: Ajuste) -> Result<(), Fallo> {
        match ajuste {
            Ajuste::Emparejar(s) => self.emparejar(s)?,
            Ajuste::Desemparejar => self.desemparejar(aparato)?,
            Ajuste::Embrague(v) => self.embrague(aparato, v)?,
            _ => return Err(Fallo::no_soportado("ese ajuste en este aparato")),
        }
        self.despachar(t)
    }

    /// Lo que el receptor avisa mientras se empareja; `d` es el informe entero.
    pub fn aviso_de_receptor(&mut self, d: &[u8], cambios: &mut Cambios) {
        let byte = |n: usize| d.get(n).copied().unwrap_or(0);
        let (sub, direccion) = (byte(2), byte(3));
        // Los datos empiezan en el byte 4.
        let dato = |n: usize| byte(4 + n);
        match sub {
            AVISO_CERRADURA => cambios.notas.push(match (direccion & 1 != 0, dato(0)) {
                (true, 0) => String::from("receptor: esperando un aparato nuevo"),
                (false, 0) => String::from("receptor: dejó de esperar"),
                (_, e) => format!("receptor: el emparejamiento falló con el error {:#04x}", e),
            }),
            AVISO_DESCUBRIMIENTO => {
                self.hallazgo.buscando = direccion == 0;
                if dato(0) != 0 {
                    cambios.notas.push(format!("receptor: la búsqueda falló con el error {:#04x}", dato(0)));
                }
            }
            AVISO_HALLADO if self.hallazgo.buscando => self.hallado(d, cambios),
            AVISO_EMPAREJADO => {
                if dato(0) != 0 {
                    cambios.notas.push(format!("receptor: el emparejamiento falló con el error {:#04x}", dato(0)));
                } else if direccion == 0x02 {
                    cambios.notas.push(format!("receptor: emparejado en el puesto {}", dato(7)));
                }
            }
            AVISO_CLAVE => {
                let clave: String = (0..6).map(|n| char::from(dato(n))).filter(char::is_ascii_digit).collect();
                let numero: u32 = clave.parse().unwrap_or(0);
                cambios.notas.push(if self.hallazgo.autenticacion & 0x01 != 0 {
                    format!("receptor: teclee {} en el aparato nuevo y pulse Intro", clave)
                } else {
                    // Diez pulsaciones, el bit más alto primero: 1 derecho, 0 izquierdo.
                    let pasos: String = (0..10).rev().map(|b| if numero >> b & 1 != 0 { 'D' } else { 'I' }).collect();
                    format!("receptor: en el ratón nuevo pulse {} (I izquierdo, D derecho) y luego los dos a la vez", pasos)
                });
            }
            _ => {}
        }
    }

    /// Llega en partes: la 0 trae la dirección y la 1 el nombre; con las dos se
    /// empareja el primero que aparezca.
    fn hallado(&mut self, d: &[u8], cambios: &mut Cambios) {
        let byte = |n: usize| d.get(n).copied().unwrap_or(0);
        let dato = |n: usize| byte(4 + n);
        let contador = u16::from_le_bytes([byte(3), dato(0)]);
        if *self.hallazgo.contador.get_or_insert(contador) != contador {
            return;
        }
        match dato(1) {
            0 => {
                self.hallazgo.clase = dato(3);
                self.hallazgo.direccion = Some(core::array::from_fn(|n| dato(6 + n)));
                self.hallazgo.autenticacion = dato(14);
            }
            1 => {
                let Some(a) = self.hallazgo.direccion.take() else { return };
                let nombre: String = (0..usize::from(dato(2)).min(13)).map(|n| char::from(dato(3 + n))).collect();
                cambios.notas.push(format!("receptor: encontrado «{}», emparejando", nombre));
                self.hallazgo.buscando = false;
                let entropia = if self.hallazgo.clase == TECLADO { 20 } else { 10 };
                // Acción, puesto (0: el que elija), dirección, autenticación y entropía.
                let p = [ABRIR, 0, a[0], a[1], a[2], a[3], a[4], a[5], self.hallazgo.autenticacion, entropia];
                self.pedir(Pedido::armar(PROPIO, Para::Emparejar, LARGO, PONER_LARGO, REG_BOLT, &p));
            }
            _ => {}
        }
    }
}
