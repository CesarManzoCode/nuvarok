//! Paneles Synaptics en su modo absoluto: posición, presión y ancho, el segundo
//! dedo por paquetes de gestos avanzados, clickpads, botones de más y el puerto
//! de paso por el que hablan la palanca o un ratón externo.

use alloc::boxed::Box;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::entrada::{InfoAparato, Salida, boton};

use crate::panel::{self, Botones, Ficha, Limites, Paquete, Punto, Seguidor};
use crate::{Protocolo, Puerto, en_rodajas, orden};

// Preguntas.
const IDENTIDAD: u8 = 0x00;
const MODOS: u8 = 0x01;
const CAPACIDADES: u8 = 0x02;
const MODELO: u8 = 0x03;
const RESOLUCION: u8 = 0x08;
const AMPLIADAS: u8 = 0x09;
const AMPLIADAS_0C: u8 = 0x0c;
const MAXIMOS: u8 = 0x0d;
const MINIMOS: u8 = 0x0f;
const AMPLIADAS_10: u8 = 0x10;

// El byte de modo.
const ABSOLUTO: u8 = 0x80;
const RAPIDO: u8 = 0x40;
const SIN_GESTOS: u8 = 0x04;
const CON_ANCHO: u8 = 0x01;
/// Segundo argumento de la frecuencia con que se fija el modo.
const FIJAR_MODO: u8 = 0x14;
/// Y con que se manda un byte al puerto de paso.
const AL_PASO: u8 = 0x28;
/// Con que se piden los gestos avanzados.
const GESTOS_AVANZADOS: u8 = 0xc8;

#[derive(Default)]
struct Datos {
    identidad: u32,
    modelo: u32,
    capacidades: u32,
    ampliadas: u32,
    ampliadas_0c: u32,
    ampliadas_10: u32,
    limites: Limites,
    /// El número de placa; 0 en los anteriores a la 7.5.
    placa: u32,
}

/// Paneles que no dicen bien sus límites: nombres del firmware, el intervalo de
/// números de placa al que vale y los límites (x mínimo y máximo, y lo mismo).
const LIMITES_POR_MODELO: &[(&[&str], u32, u32, [i32; 4])] = &[
    (&["LEN0033"], 0, u32::MAX, [1024, 5052, 2258, 4832]),
    (&["LEN0042"], 0, u32::MAX, [1232, 5710, 1156, 4696]),
    (&["LEN0034", "LEN0036", "LEN0037", "LEN0039", "LEN2002", "LEN2004"], 0, 2961, [1024, 5112, 2024, 4832]),
    (&["LEN2000"], 0, u32::MAX, [1024, 5113, 2021, 4832]),
    (&["LEN2001"], 0, u32::MAX, [1024, 5022, 2508, 4832]),
    (&["LEN2006"], 2691, 2691, [1024, 5045, 2457, 4832]),
    (&["LEN2006"], 0, u32::MAX, [1264, 5675, 1171, 4688]),
];

impl Datos {
    fn extendido(&self) -> bool {
        self.capacidades & 1 << 23 != 0
    }
    fn clickpad(&self) -> bool {
        self.ampliadas_0c & (1 << 20 | 1 << 8) != 0
    }
    fn gestos_avanzados(&self) -> bool {
        self.ampliadas_0c & (1 << 19 | 1 << 11) != 0
    }
    fn multidedo(&self) -> bool {
        self.capacidades & 1 << 1 != 0 || self.gestos_avanzados()
    }
    fn medio(&self) -> bool {
        self.capacidades & 1 << 18 != 0
    }
    fn cuatro_botones(&self) -> bool {
        self.capacidades & 1 << 3 != 0
    }
    fn paso(&self) -> bool {
        self.capacidades & 1 << 7 != 0
    }
    fn botones_de_mas(&self) -> u32 {
        // Más de ocho no vale.
        let n = self.ampliadas >> 12 & 0x0f;
        if n > 8 { 0 } else { n }
    }
    fn botones_de_palanca(&self) -> bool {
        self.ampliadas_10 & 1 << 16 != 0
    }
    /// Versión como `mayor << 8 | menor`.
    fn version(&self) -> u32 {
        (self.identidad & 0x0f) << 8 | (self.identidad >> 16 & 0xff)
    }
}

fn preguntar(puerto: &mut dyn Puerto, cual: u8) -> Result<[u8; 3], Fallo> {
    let mut r = [0u8; 3];
    en_rodajas(puerto, cual)?;
    puerto.orden(orden::ESTADO, &[], &mut r)?;
    Ok(r)
}

fn numero(puerto: &mut dyn Puerto, cual: u8) -> Result<u32, Fallo> {
    let r = preguntar(puerto, cual)?;
    Ok(u32::from(r[0]) << 16 | u32::from(r[1]) << 8 | u32::from(r[2]))
}

/// Las coordenadas de las preguntas de máximos y mínimos.
fn coordenadas(r: [u8; 3]) -> (i32, i32) {
    (i32::from(r[0]) << 5 | i32::from(r[1] & 0x0f) << 1, i32::from(r[2]) << 5 | i32::from(r[1] & 0xf0) >> 3)
}

fn interrogar(puerto: &mut dyn Puerto) -> Result<Datos, Fallo> {
    let mut d = Datos { identidad: numero(puerto, IDENTIDAD)?, ..Datos::default() };
    d.modelo = numero(puerto, MODELO)?;
    // Desde la 7.5 la pregunta de modos dice si hay más preguntas.
    if d.version() >= 0x705 {
        let modos = preguntar(puerto, MODOS)?;
        d.placa = u32::from(modos[0] & 0xfc) << 6 | u32::from(modos[1]);
        if modos[0] & 0x02 != 0 {
            d.ampliadas_10 = numero(puerto, AMPLIADAS_10)?;
        }
    }
    let caps = numero(puerto, CAPACIDADES)?;
    if d.version() < 0x705 && (caps >> 8 & 0xff) != 0x47 {
        return Err(Fallo::protocolo("Synaptics antiguo que no contesta sus capacidades"));
    }
    d.capacidades = if caps & 1 << 23 != 0 { caps } else { 0 };
    let preguntas = d.capacidades >> 20 & 7;
    if preguntas >= 1 {
        d.ampliadas = numero(puerto, AMPLIADAS)?;
    }
    if preguntas >= 4 {
        d.ampliadas_0c = numero(puerto, AMPLIADAS_0C)?;
    }
    // Los límites de siempre, mientras el aparato no diga otros.
    let mut l = Limites { x_min: 1472, x_max: 5472, y_min: 1408, y_max: 4448, x_res: 0, y_res: 0 };
    if d.identidad & 0x0f >= 4 {
        let r = preguntar(puerto, RESOLUCION)?;
        if r[0] != 0 && r[1] & 0x80 != 0 && r[2] != 0 {
            (l.x_res, l.y_res) = (i32::from(r[0]), i32::from(r[2]));
        }
        if preguntas >= 5 && d.ampliadas_0c & 1 << 17 != 0 {
            let (x, y) = coordenadas(preguntar(puerto, MAXIMOS)?);
            if x > 0 && y > 0 {
                (l.x_max, l.y_max) = (x, y);
            }
        }
        if d.ampliadas_0c & 1 << 13 != 0 && (preguntas >= 7 || d.version() == 0x801) {
            let (x, y) = coordenadas(preguntar(puerto, MINIMOS)?);
            if x < l.x_max && y < l.y_max {
                (l.x_min, l.y_min) = (x, y);
            }
        }
    }
    let ids = puerto.identificadores();
    let propios = LIMITES_POR_MODELO.iter().find(|(nombres, desde, hasta, _)| {
        (*desde..=*hasta).contains(&d.placa) && ids.iter().any(|i| nombres.contains(&i.as_str()))
    });
    if let Some(&(.., [x_min, x_max, y_min, y_max])) = propios {
        (l.x_min, l.x_max, l.y_min, l.y_max) = (x_min, x_max, y_min, y_max);
    }
    d.limites = l;
    Ok(d)
}

struct Synaptics {
    datos: Datos,
    paquete: Paquete,
    botones: Botones,
    dedos: Seguidor,
    /// Posición y presión del segundo dedo, del último paquete de gestos.
    segundo: Option<Punto>,
    /// Cuántos dedos dijo el firmware en su paquete de cuenta.
    cuenta: u8,
}

/// Se reconoce por el byte fijo de la respuesta tras cuatro resoluciones 0.
pub fn detectar(puerto: &mut dyn Puerto) -> Result<Option<Box<dyn Protocolo>>, Fallo> {
    for _ in 0..4 {
        puerto.orden(orden::RESOLUCION, &[0], &mut [])?;
    }
    let mut r = [0u8; 3];
    puerto.orden(orden::ESTADO, &[], &mut r)?;
    if r[1] != 0x47 {
        return Ok(None);
    }
    let mut p = Synaptics {
        datos: Datos::default(),
        paquete: Paquete::default(),
        botones: Botones::default(),
        dedos: Seguidor::default(),
        segundo: None,
        cuenta: 0,
    };
    p.reiniciar(puerto)?;
    Ok(Some(Box::new(p)))
}

impl Synaptics {
    /// El panel cuenta hacia arriba.
    fn voltear(&self, y: i32) -> i32 {
        self.datos.limites.y_max.saturating_add(self.datos.limites.y_min).saturating_sub(y)
    }

    fn procesar(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        let d = &self.datos;
        // Paquete del puerto de paso: los tres bytes del otro aparato.
        if d.paso() && b[0] & 0xfc == 0x84 && b[3] & 0xcc == 0xc4 {
            // Las confirmaciones de sus órdenes tienen los desbordamientos puestos.
            if b[1] & 0xc0 == 0 {
                panel::relativo(aparato, [b[1], b[4], b[5]], &mut self.botones, 8, salida);
            }
            return;
        }
        let nuevo = d.modelo & 1 << 7 != 0;
        let ancho = if nuevo {
            (b[0] & 0x30) >> 2 | (b[0] & 0x04) >> 1 | (b[3] & 0x04) >> 2
        } else {
            (b[1] & 0x80) >> 4 | (b[0] & 0x04) >> 1
        };
        if nuevo && d.gestos_avanzados() && ancho == 2 {
            match (b[5] & 0x30) >> 4 {
                // El segundo dedo, a media resolución.
                1 => {
                    let x = (i32::from(b[4] & 0x0f) << 8 | i32::from(b[1])) << 1;
                    let y = (i32::from(b[4] & 0xf0) << 4 | i32::from(b[2])) << 1;
                    let z = u16::from((b[3] & 0x30) | (b[5] & 0x0f)) << 1;
                    self.segundo = (z > 0).then_some(Punto { x, y: self.voltear(y), presion: z.saturating_mul(257), ..Punto::default() });
                }
                2 => self.cuenta = b[1],
                _ => {}
            }
            return;
        }
        let (mut x, mut y, z) = if nuevo {
            (
                i32::from(b[3] & 0x10) << 8 | i32::from(b[1] & 0x0f) << 8 | i32::from(b[4]),
                i32::from(b[3] & 0x20) << 7 | i32::from(b[1] & 0xf0) << 4 | i32::from(b[5]),
                b[2],
            )
        } else {
            (
                i32::from(b[1] & 0x1f) << 8 | i32::from(b[2]),
                i32::from(b[4] & 0x1f) << 8 | i32::from(b[5]),
                (b[0] & 0x30) << 2 | (b[3] & 0x3f),
            )
        };
        // Valores que dieron la vuelta: son negativos; 8176 es «en el borde».
        for v in [&mut x, &mut y] {
            if *v > 8176 {
                *v -= 1 << 13;
            } else if *v == 8176 {
                *v = 6143;
            }
        }
        // Botones.
        let (izquierdo, derecho) = (b[0] & 1 != 0, b[0] & 2 != 0);
        let otro = (b[0] ^ b[3]) & 0x03;
        if nuevo && d.clickpad() {
            self.botones.tres(aparato, otro & 1 != 0, false, false, salida);
        } else {
            self.botones.tres(aparato, izquierdo, derecho, nuevo && d.medio() && otro & 1 != 0, salida);
        }
        if nuevo && d.cuatro_botones() {
            self.botones.poner(aparato, 3, boton::ADELANTE, otro & 1 != 0, salida);
            self.botones.poner(aparato, 4, boton::ATRAS, otro & 2 != 0, salida);
        }
        let de_mas = d.botones_de_mas();
        // Las versiones 8.1 y 8.2 solo los mandan con el bit puesto.
        let solo_con_bit = matches!(d.version(), 0x801 | 0x802);
        if nuevo && de_mas > 0 && (otro & 2 != 0 || !solo_con_bit) {
            let bits = (de_mas + 1) >> 1;
            let mascara = (1u8 << bits.min(7)) - 1;
            let puestos = if otro & 2 != 0 {
                u32::from(b[4] & mascara) | u32::from(b[5] & mascara) << bits
            } else {
                0
            };
            if d.botones_de_palanca() {
                // Los de la palanca: izquierdo, medio y derecho.
                for (i, codigo) in [boton::IZQUIERDO, boton::MEDIO, boton::DERECHO].into_iter().enumerate() {
                    self.botones.poner(aparato, 11 + i as u32, codigo, puestos & 1 << i != 0, salida);
                }
            } else {
                for i in 0..bits {
                    for (lugar, bit) in [(2 * i, i), (2 * i + 1, i + bits)] {
                        let codigo = boton::GENERICO + lugar as u16;
                        self.botones.poner(aparato, 16 + lugar, codigo, puestos & 1u32.wrapping_shl(bit) != 0, salida);
                    }
                }
            }
        }
        let extendido = d.extendido();
        // Con dos o tres bytes de desplazamiento el paquete no trae posición.
        if ancho == 2 && nuevo && d.medio() && !d.gestos_avanzados() {
            return;
        }
        let dedos: usize = if z < 25 || x <= 1 {
            0
        } else if extendido && d.multidedo() && ancho == 0 {
            2
        } else if extendido && d.multidedo() && ancho == 1 {
            usize::from(self.cuenta).max(3)
        } else {
            1
        };
        let primero = Punto {
            x,
            y: self.voltear(y),
            presion: u16::from(z) * 257,
            ancho: 0,
            palma: extendido && ancho >= 14,
        };
        let mut puntos = Vec::with_capacity(panel::DEDOS);
        if dedos > 0 {
            puntos.push(primero);
            if dedos > 1 {
                // Sin su paquete todavía, el segundo se cuenta donde el primero.
                puntos.push(self.segundo.unwrap_or(primero));
            }
            while puntos.len() < dedos.min(panel::DEDOS) {
                puntos.push(primero);
            }
        }
        if dedos < 2 {
            self.segundo = None;
            self.cuenta = 0;
        }
        self.dedos.informar(aparato, &puntos, salida);
    }
}

impl Protocolo for Synaptics {
    fn aparato(&self) -> InfoAparato {
        let d = &self.datos;
        let mut botones = Vec::from([boton::IZQUIERDO]);
        if !d.clickpad() {
            botones.push(boton::DERECHO);
        }
        if d.medio() || d.paso() {
            botones.push(boton::MEDIO);
        }
        panel::aparato(&Ficha {
            nombre: if d.paso() { "panel Synaptics con palanca" } else { "panel Synaptics" },
            limites: d.limites,
            contactos: if d.multidedo() { panel::DEDOS as u8 } else { 1 },
            clickpad: d.clickpad(),
            presion: true,
            tamano: false,
            con_puntero: d.paso(),
            botones: &botones,
        })
    }

    fn byte(&mut self, byte: u8, aparato: u16, salida: &mut Salida) {
        // Bits fijos de los bytes 0 y 3 de cada formato.
        let nuevo = self.datos.modelo & 1 << 7 != 0;
        let vale = match (nuevo, self.paquete.n) {
            (true, 0) => byte & 0xc0 == 0x80,
            (true, 3) => byte & 0xc0 == 0xc0,
            (false, 0) => byte & 0xc0 == 0xc0,
            (false, 3) => byte & 0xc0 == 0x80,
            (false, 1) | (false, 4) => byte & 0x60 == 0,
            _ => true,
        };
        if !vale {
            self.paquete.vaciar();
            return;
        }
        if self.paquete.agregar(byte) == 6 {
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
        self.segundo = None;
        self.cuenta = 0;
        self.datos = interrogar(puerto)?;
        let mut modo = ABSOLUTO | RAPIDO | SIN_GESTOS;
        if self.datos.extendido() {
            modo |= CON_ANCHO;
        }
        en_rodajas(puerto, modo)?;
        puerto.orden(orden::FRECUENCIA, &[FIJAR_MODO], &mut [])?;
        if self.datos.gestos_avanzados() {
            en_rodajas(puerto, MODELO)?;
            puerto.orden(orden::FRECUENCIA, &[GESTOS_AVANZADOS], &mut [])?;
        }
        if self.datos.paso() {
            // Que el del puerto de paso empiece a informar.
            en_rodajas(puerto, orden::ENCENDER)?;
            puerto.orden(orden::FRECUENCIA, &[AL_PASO], &mut [])?;
        }
        Ok(())
    }
}
