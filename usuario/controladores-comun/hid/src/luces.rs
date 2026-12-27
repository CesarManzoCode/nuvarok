//! Luces de colores de aparatos HID que además son de entrada. La interfaz la
//! tiene el módulo de `entrada` que los atiende: los informes de las luces pasan
//! por su transporte y nadie más la toma. Protocolos en I-117.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Fallo, espera};

use crate::{TipoInforme, Transporte};

// --- Logitech, HID++ 2.0 -------------------------------------------------------------------------

/// Número de programa de las órdenes de luces: distinto del que use quien
/// atiende el aparato, para que las respuestas no se confundan.
const PROGRAMA: u8 = 0x0b;
const LARGO: u8 = 0x11;
const MAX_ZONAS: u8 = 16;
const MAX_EFECTOS: u8 = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Paso {
    /// Buscando la función 0x8071 y, si no está, la 0x8070.
    Raiz { nueva: bool },
    Cuantas,
    Zona(u8),
    Efecto { zona: u8, efecto: u8, cuantos: u8 },
    Listo,
    /// El aparato no tiene luces que se sepan mandar.
    Sin,
}

/// Las luces de un aparato HID++. No espera: quien atiende el aparato manda lo
/// que `empezar` e `informe` devuelven y le entrega los informes de entrada.
pub struct LucesLogitech {
    /// 0xFF en un aparato directo; el puesto en un receptor.
    puesto: u8,
    paso: Paso,
    funcion: u8,
    nueva: bool,
    zonas: u8,
    /// Índice del efecto fijo de cada zona.
    fijos: Vec<u8>,
    /// Índice y byte de función de la orden sin contestar.
    pendiente: (u8, u8),
}

impl LucesLogitech {
    pub fn nuevo(puesto: u8) -> LucesLogitech {
        LucesLogitech { puesto, paso: Paso::Sin, funcion: 0, nueva: true, zonas: 0, fijos: Vec::new(), pendiente: (0, 0) }
    }

    /// El primer informe del hallazgo, o de rehacerlo.
    pub fn empezar(&mut self) -> [u8; 20] {
        self.fijos.clear();
        self.paso = Paso::Raiz { nueva: true };
        self.armar(0, 0x00, &[0x80, 0x71])
    }

    fn armar(&mut self, indice: u8, orden: u8, argumentos: &[u8]) -> [u8; 20] {
        let mut t = [0u8; 20];
        t[..4].copy_from_slice(&[LARGO, self.puesto, indice, orden | PROGRAMA]);
        for (destino, valor) in t[4..].iter_mut().zip(argumentos) {
            *destino = *valor;
        }
        self.pendiente = (indice, orden | PROGRAMA);
        t
    }

    /// `None` si el informe no es de las luces. Si lo es, lo consume y da el
    /// siguiente que haya que mandar, si hay.
    pub fn informe(&mut self, r: &[u8]) -> Option<Option<[u8; 20]>> {
        if r.len() < 7 || !matches!(r[0], 0x10 | 0x11) || r[1] != self.puesto || r[3] & 0x0f != PROGRAMA && !matches!(r[2], 0x8f | 0xff) {
            return None;
        }
        let (indice, orden) = self.pendiente;
        if matches!(r[2], 0x8f | 0xff) && r[3] == indice && r[4] == orden {
            self.paso = if self.paso == Paso::Listo { Paso::Listo } else { Paso::Sin };
            return Some(None);
        }
        if r[2] != indice || r[3] != orden {
            return None;
        }
        let mut d = [0u8; 16];
        for (destino, valor) in d.iter_mut().zip(&r[4..]) {
            *destino = *valor;
        }
        Some(self.avanzar(d))
    }

    fn avanzar(&mut self, d: [u8; 16]) -> Option<[u8; 20]> {
        match self.paso {
            Paso::Raiz { nueva } => {
                if d[0] != 0 {
                    (self.funcion, self.nueva, self.paso) = (d[0], nueva, Paso::Cuantas);
                    let argumentos: &[u8] = if nueva { &[0xff, 0xff, 0] } else { &[] };
                    Some(self.armar(self.funcion, 0x00, argumentos))
                } else if nueva {
                    self.paso = Paso::Raiz { nueva: false };
                    Some(self.armar(0, 0x00, &[0x80, 0x70]))
                } else {
                    self.paso = Paso::Sin;
                    None
                }
            }
            Paso::Cuantas => {
                self.zonas = if self.nueva { d[2] } else { d[0] }.min(MAX_ZONAS);
                self.pedir_zona(0)
            }
            Paso::Zona(zona) => {
                let cuantos = if self.nueva { d[4] } else { d[3] }.min(MAX_EFECTOS);
                self.pedir_efecto(zona, 0, cuantos)
            }
            Paso::Efecto { zona, efecto, cuantos } => {
                // El tipo 1 es el color fijo.
                if u16::from_be_bytes([d[2], d[3]]) == 0x0001 {
                    self.fijos.push(efecto);
                    self.pedir_zona(zona.saturating_add(1))
                } else {
                    self.pedir_efecto(zona, efecto.saturating_add(1), cuantos)
                }
            }
            Paso::Listo | Paso::Sin => None,
        }
    }

    fn pedir_zona(&mut self, zona: u8) -> Option<[u8; 20]> {
        if zona >= self.zonas {
            self.paso = if self.fijos.is_empty() { Paso::Sin } else { Paso::Listo };
            return None;
        }
        self.paso = Paso::Zona(zona);
        let (orden, argumentos): (u8, [u8; 2]) = if self.nueva { (0x00, [zona, 0xff]) } else { (0x10, [zona, 0]) };
        Some(self.armar(self.funcion, orden, &argumentos))
    }

    fn pedir_efecto(&mut self, zona: u8, efecto: u8, cuantos: u8) -> Option<[u8; 20]> {
        // Una zona sin color fijo corta la lista: las siguientes no tendrían su número.
        if efecto >= cuantos {
            self.paso = if self.fijos.is_empty() { Paso::Sin } else { Paso::Listo };
            return None;
        }
        self.paso = Paso::Efecto { zona, efecto, cuantos };
        let orden = if self.nueva { 0x00 } else { 0x20 };
        Some(self.armar(self.funcion, orden, &[zona, efecto]))
    }

    /// Vacío hasta que termina el hallazgo, o si no hay luces.
    pub fn zonas(&self) -> Vec<String> {
        if self.paso != Paso::Listo {
            return Vec::new();
        }
        (1..=self.fijos.len()).map(|i| format!("zona {}", i)).collect()
    }

    /// Los dos informes que ponen un color: tomar el mando y poner la zona. No
    /// se guarda en el aparato.
    pub fn color(&mut self, zona: u8, color: [u8; 3]) -> Result<[[u8; 20]; 2], Fallo> {
        let fijo = match self.fijos.get(usize::from(zona)) {
            Some(&f) if self.paso == Paso::Listo => f,
            _ => return Err(Fallo::no_soportado("esa zona de luz en este aparato")),
        };
        let mando = if self.nueva {
            self.armar(self.funcion, 0x50, &[0x01, 0x03, 0x05])
        } else {
            self.armar(self.funcion, 0x80, &[0x01, 0x01])
        };
        let orden = if self.nueva { 0x10 } else { 0x30 };
        let poner = self.armar(self.funcion, orden, &[zona, fijo, color[0], color[1], color[2], 0x02]);
        Ok([mando, poner])
    }
}

// --- Razer ---------------------------------------------------------------------------------------

/// El informe de 90 bytes; la suma es el XOR de los bytes 2 a 87.
fn razer_informe(transaccion: u8, clase: u8, orden: u8, argumentos: &[u8]) -> [u8; 90] {
    let mut r = [0u8; 90];
    r[1] = transaccion;
    r[5] = argumentos.len().min(80) as u8;
    r[6] = clase;
    r[7] = orden;
    for (destino, valor) in r[8..88].iter_mut().zip(argumentos) {
        *destino = *valor;
    }
    r[88] = r[2..88].iter().fold(0, |a, b| a ^ b);
    r
}

/// Pone el color de un teclado o ratón Razer por informes de característica de
/// su interfaz 0, sin tocar sus informes de entrada. `forma` recuerda la
/// transacción y la familia de órdenes que el modelo aceptó.
pub fn color_razer(t: &mut dyn Transporte, forma: &mut Option<(u8, bool)>, color: [u8; 3]) -> Result<(), Fallo> {
    let [r, g, b] = color;
    let formas: Vec<(u8, bool)> = match *forma {
        Some(f) => alloc::vec![f],
        None => [0x3f, 0x1f, 0xff].into_iter().flat_map(|t| [(t, true), (t, false)]).collect(),
    };
    let mut estado = 0;
    for (transaccion, extendida) in formas {
        let informe = if extendida {
            // Guardado variable, LED 0, efecto fijo (1) de un color.
            razer_informe(transaccion, 0x0f, 0x02, &[1, 0, 1, 0, 0, 1, r, g, b])
        } else {
            // Efecto fijo (6) de la familia clásica.
            razer_informe(transaccion, 0x03, 0x0a, &[0x06, r, g, b])
        };
        t.poner(TipoInforme::Caracteristica, 0, &informe)?;
        espera::pausa_ms(20);
        let respuesta = t.pedir(TipoInforme::Caracteristica, 0, 90)?;
        estado = respuesta.first().copied().unwrap_or(0);
        if estado == 0x02 {
            *forma = Some((transaccion, extendida));
            return Ok(());
        }
    }
    Err(Fallo::protocolo(format!("el Razer no aceptó el color (estado {:#04x})", estado)))
}
