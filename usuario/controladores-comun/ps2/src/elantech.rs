//! Paneles Elan (Elantech) por PS/2, hardware versiones 1 a 4: paquetes de una
//! posición (v1), de una o dos (v2 y v3) y de cinco dedos con número propio
//! (v4), además de su palanca.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::entrada::{Contacto, InfoAparato, Salida, Suceso, boton};

use crate::panel::{self, Botones, Ficha, Limites, Paquete, Punto, Seguidor};
use crate::{Protocolo, Puerto, en_rodajas, orden};

// Preguntas.
const IDENTIFICADOR: u8 = 0x00;
const VERSION: u8 = 0x01;
const CAPACIDADES: u8 = 0x02;
const MUESTRA: u8 = 0x03;
const RESOLUCION: u8 = 0x04;
/// Prefijo de las órdenes propias.
const PROPIA: u8 = 0xf8;
const LEER_REGISTRO: u8 = 0x10;
const ESCRIBIR_REGISTRO: u8 = 0x11;
const REGISTRO: u8 = 0x00;

#[derive(Default)]
struct Datos {
    version: u32,
    /// 1 a 4.
    hardware: u8,
    capacidades: [u8; 3],
    muestra: [u8; 3],
    limites: Limites,
    /// Milímetros por traza del firmware, en cuentas (v4).
    ancho_traza: i32,
    crc: bool,
}

impl Datos {
    fn clickpad(&self) -> bool {
        self.version & 0x001000 != 0
    }
    fn palanca(&self) -> bool {
        self.capacidades[0] & 0x80 != 0
    }
    fn con_presion(&self) -> bool {
        self.hardware >= 2 && self.version >= 0x020800
    }
    /// Los dos firmwares antiguos con el cursor saltarín.
    fn saltarin(&self) -> bool {
        self.version == 0x020022 || self.version == 0x020600
    }
}

/// Pregunta de tres bytes: en rodajas hasta v2, con el prefijo desde v3.
fn preguntar(puerto: &mut dyn Puerto, hardware: u8, cual: u8) -> Result<[u8; 3], Fallo> {
    let mut r = [0u8; 3];
    if hardware >= 3 {
        puerto.orden(PROPIA, &[], &mut [])?;
        puerto.orden(cual, &[], &mut [])?;
    } else {
        en_rodajas(puerto, cual)?;
    }
    puerto.orden(orden::ESTADO, &[], &mut r)?;
    Ok(r)
}

/// Cada paso de las órdenes propias es el prefijo y un byte.
fn pasos(puerto: &mut dyn Puerto, bytes: &[u8]) -> Result<(), Fallo> {
    for &b in bytes {
        puerto.orden(PROPIA, &[], &mut [])?;
        puerto.orden(b, &[], &mut [])?;
    }
    Ok(())
}

fn escribir_registro(puerto: &mut dyn Puerto, hardware: u8, registro: u8, valor: u8) -> Result<(), Fallo> {
    match hardware {
        1 => {
            en_rodajas(puerto, ESCRIBIR_REGISTRO)?;
            en_rodajas(puerto, registro)?;
            en_rodajas(puerto, valor)?;
        }
        2 => pasos(puerto, &[ESCRIBIR_REGISTRO, registro, valor])?,
        3 => pasos(puerto, &[REGISTRO, registro, valor])?,
        _ => pasos(puerto, &[REGISTRO, registro, REGISTRO, valor])?,
    }
    puerto.orden(orden::ESCALA_1_A_1, &[], &mut [])
}

fn leer_registro(puerto: &mut dyn Puerto, hardware: u8, registro: u8) -> Result<u8, Fallo> {
    let mut r = [0u8; 3];
    match hardware {
        1 => {
            en_rodajas(puerto, LEER_REGISTRO)?;
            en_rodajas(puerto, registro)?;
        }
        2 => pasos(puerto, &[LEER_REGISTRO, registro])?,
        _ => pasos(puerto, &[REGISTRO, registro])?,
    }
    puerto.orden(orden::ESTADO, &[], &mut r)?;
    Ok(if hardware == 4 { r[1] } else { r[0] })
}

fn hardware(version: u32) -> Option<u8> {
    if version < 0x020030 || version == 0x020600 {
        return Some(1);
    }
    match version >> 16 & 0x0f {
        2 | 4 => Some(2),
        5 => Some(3),
        6..=15 => Some(4),
        _ => None,
    }
}

fn interrogar(puerto: &mut dyn Puerto) -> Result<Datos, Fallo> {
    let v = preguntar(puerto, 1, VERSION)?;
    let version = u32::from(v[0]) << 16 | u32::from(v[1]) << 8 | u32::from(v[2]);
    let Some(hw) = hardware(version) else {
        return Err(Fallo::no_soportado(&format!("un panel Elan de versión desconocida {:#08x}", version)));
    };
    let mut d = Datos { version, hardware: hw, crc: version & 0x4000 != 0, ..Datos::default() };
    d.capacidades = preguntar(puerto, hw, CAPACIDADES)?;
    if hw != 1 {
        d.muestra = preguntar(puerto, hw, MUESTRA)?;
    }
    if hw == 3 && d.muestra[1] == 0x74 {
        return Err(Fallo::no_soportado("el modo absoluto de este panel Elan v3 (falla en su firmware)"));
    }
    let mut l = Limites::default();
    match hw {
        1 => (l.x_min, l.x_max, l.y_min, l.y_max) = (32, 544, 32, 352),
        2 => {
            if matches!(version, 0x020800 | 0x020b00 | 0x020030) {
                (l.x_max, l.y_max) = (1152, 768);
            } else {
                let i = if version > 0x020800 && version < 0x020900 { 1 } else { 2 };
                let id = preguntar(puerto, hw, IDENTIFICADOR)?;
                let (cx, cy) = ((i32::from(d.capacidades[1]) - i).max(0), (i32::from(d.capacidades[2]) - i).max(0));
                if version >> 16 == 0x14 && id[1] & 0x10 != 0 {
                    let m = preguntar(puerto, hw, MUESTRA)?;
                    (l.x_max, l.y_max) = (cx * i32::from(m[1]) / 2, cy * i32::from(m[2]) / 2);
                } else if version == 0x040216 {
                    (l.x_max, l.y_max) = (819, 405);
                } else if matches!(version, 0x040219 | 0x040215) {
                    (l.x_max, l.y_max) = (900, 500);
                } else {
                    (l.x_max, l.y_max) = (cx * 64, cy * 64);
                }
            }
        }
        _ => {
            let id = preguntar(puerto, hw, IDENTIFICADOR)?;
            l.x_max = i32::from(id[0] & 0x0f) << 8 | i32::from(id[1]);
            l.y_max = i32::from(id[0] & 0xf0) << 4 | i32::from(id[2]);
            (l.x_res, l.y_res) = (31, 31);
            if hw == 4 {
                let trazas = i32::from(d.capacidades[1]);
                if trazas < 2 || trazas > l.x_max {
                    return Err(Fallo::protocolo(format!("el panel Elan dice {} trazas", trazas)));
                }
                d.ancho_traza = l.x_max / (trazas - 1);
                let r = preguntar(puerto, hw, RESOLUCION)?;
                let cuentas = |n: u8| (i32::from(n) * 10 + 790) * 10 / 254;
                (l.x_res, l.y_res) = (cuentas(r[1] & 0x0f), cuentas(r[1] >> 4));
            }
        }
    }
    if l.x_max <= l.x_min || l.y_max <= l.y_min {
        return Err(Fallo::protocolo(format!("el panel Elan {:#08x} dio un tamaño imposible", version)));
    }
    d.limites = l;
    Ok(d)
}

fn modo_absoluto(puerto: &mut dyn Puerto, d: &Datos) -> Result<(), Fallo> {
    let hw = d.hardware;
    match hw {
        1 => {
            escribir_registro(puerto, hw, 0x10, 0x16)?;
            escribir_registro(puerto, hw, 0x11, 0x8f)?;
        }
        2 => {
            escribir_registro(puerto, hw, 0x10, 0x54)?;
            escribir_registro(puerto, hw, 0x11, 0x88)?;
            escribir_registro(puerto, hw, 0x21, 0x60)?;
        }
        3 => escribir_registro(puerto, hw, 0x10, 0x0b)?,
        // v4 no tiene registro 0x10 que releer.
        _ => return escribir_registro(puerto, hw, 0x07, 0x01),
    }
    let leido = leer_registro(puerto, hw, 0x10)?;
    if hw == 1 && leido & 0x04 == 0 {
        return Err(Fallo::protocolo(format!("el panel Elan no pasa al modo absoluto (registro 0x10 = {:#04x})", leido)));
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Dedo {
    x: i32,
    y: i32,
    presion: u16,
    ancho: i32,
    tocando: bool,
}

struct Elan {
    datos: Datos,
    paquete: Paquete,
    botones: Botones,
    seguidor: Seguidor,
    /// v4: el estado de los cinco, por su número.
    dedos: [Dedo; 5],
    /// v3: la primera posición del par de paquetes.
    primero: Option<Punto>,
    /// Informes de un dedo seguidos, para el firmware saltarín.
    solos: u8,
    habia: bool,
}

/// La llamada de Elan: apagar, tres escalas 1:1 y el estado.
pub fn detectar(puerto: &mut dyn Puerto) -> Result<Option<Box<dyn Protocolo>>, Fallo> {
    let mut r = [0u8; 3];
    puerto.orden(orden::APAGAR, &[], &mut [])?;
    for _ in 0..3 {
        puerto.orden(orden::ESCALA_1_A_1, &[], &mut [])?;
    }
    puerto.orden(orden::ESTADO, &[], &mut r)?;
    if r[0] != 0x3c || r[1] != 0x03 || !matches!(r[2], 0xc8 | 0x00) {
        return Ok(None);
    }
    // Hay ratones que contestan igual: la versión tiene que parecer de Elan.
    let v = preguntar(puerto, 1, VERSION)?;
    let valida = v[0] != 0
        && (v[1] == 0 || (v[0] & 0x0f >= 6 && v[1] & 0xaf == 0x0f && v[2] < 40) || ![200, 100, 80, 60, 40, 20, 10].contains(&v[2]));
    if !valida {
        return Ok(None);
    }
    let mut p = Elan {
        datos: Datos::default(),
        paquete: Paquete::default(),
        botones: Botones::default(),
        seguidor: Seguidor::default(),
        dedos: [Dedo::default(); 5],
        primero: None,
        solos: 0,
        habia: false,
    };
    p.reiniciar(puerto)?;
    Ok(Some(Box::new(p)))
}

/// Paridad impar de un byte, como la manda v1.
fn paridad(b: u8) -> u8 {
    u8::from(b.count_ones() % 2 == 0)
}

impl Elan {
    fn voltear(&self, y: i32) -> i32 {
        self.datos.limites.y_max.saturating_sub(y)
    }

    fn botones_normales(&mut self, aparato: u16, b0: u8, salida: &mut Salida) {
        if self.datos.clickpad() {
            self.botones.tres(aparato, b0 & 3 != 0, false, false, salida);
        } else {
            self.botones.tres(aparato, b0 & 1 != 0, b0 & 2 != 0, b0 & 4 != 0 && self.datos.hardware == 4, salida);
        }
    }

    /// Los paquetes de la palanca de v3 y v4.
    fn palanca(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        let marca = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) & !7;
        if !matches!(marca, 0x0600_0030 | 0x1600_8020 | 0x2680_0010 | 0x3680_8000) {
            return;
        }
        if b[4] == 0x80 || b[5] == 0x80 || b[1] >> 7 == b[4] >> 7 || b[2] >> 7 == b[5] >> 7 {
            return;
        }
        let x = i32::from(b[4]) - (i32::from(b[1] ^ 0x80) << 1);
        let y = (i32::from(b[2] ^ 0x80) << 1) - i32::from(b[5]);
        self.botones.poner(aparato, 8, boton::IZQUIERDO, b[0] & 1 != 0, salida);
        self.botones.poner(aparato, 9, boton::DERECHO, b[0] & 2 != 0, salida);
        self.botones.poner(aparato, 10, boton::MEDIO, b[0] & 4 != 0, salida);
        if x != 0 || y != 0 {
            // Como en el ratón PS/2, el aparato cuenta hacia arriba.
            salida.push((aparato, Suceso::Movimiento { dx: x, dy: -y }));
        }
    }

    fn v1(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        let antiguo = self.datos.version < 0x020000;
        let (p1, p2) = if antiguo { (b[0] >> 5 & 1, b[0] >> 4 & 1) } else { (b[0] >> 4 & 1, b[0] >> 5 & 1) };
        if (paridad(b[1]), paridad(b[2]), paridad(b[3])) != (p1, p2, b[0] >> 2 & 1) {
            return;
        }
        let dedos = if antiguo { (b[1] >> 7) + (b[1] >> 4 & 3) } else { b[0] >> 6 };
        if self.datos.saltarin() {
            if dedos != 1 {
                self.solos = 0;
            } else if self.solos < 2 {
                self.solos += 1;
                return;
            }
        }
        let punto = Punto {
            x: i32::from(b[1] & 0x0c) << 6 | i32::from(b[2]),
            y: self.voltear(i32::from(b[1] & 0x03) << 8 | i32::from(b[3])),
            ..Punto::default()
        };
        self.botones.tres(aparato, b[0] & 1 != 0, b[0] & 2 != 0, false, salida);
        if antiguo && self.datos.capacidades[0] & 0x04 != 0 {
            self.botones.poner(aparato, 3, boton::ADELANTE, b[0] & 0x40 != 0, salida);
            self.botones.poner(aparato, 4, boton::ATRAS, b[0] & 0x80 != 0, salida);
        }
        let puntos = [punto; panel::DEDOS];
        self.seguidor.informar(aparato, &puntos[..usize::from(dedos).min(panel::DEDOS)], salida);
    }

    /// Posición completa de doce bits, con presión y ancho (v2 y v3).
    fn completo(&self) -> Punto {
        let b = self.paquete.b;
        Punto {
            x: i32::from(b[1] & 0x0f) << 8 | i32::from(b[2]),
            y: self.voltear(i32::from(b[4] & 0x0f) << 8 | i32::from(b[5])),
            presion: u16::from((b[1] & 0xf0) | b[4] >> 4) * 257,
            ancho: i32::from((b[0] & 0x30) >> 2 | (b[3] & 0x30) >> 4),
            palma: false,
        }
    }

    fn v2(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        // El paquete de rebote.
        if b[..6] == [0x84, 0xff, 0xff, 0x02, 0xff, 0xff] {
            return;
        }
        let vale = if self.datos.con_presion() {
            b[0] & 0x0c == 0x04 && b[3] & 0x0f == 0x02
        } else if b[0] & 0xc0 == 0x80 {
            b[0] & 0x0c == 0x0c && b[3] & 0x0e == 0x08
        } else {
            b[0] & 0x3c == 0x3c && b[1] & 0xf0 == 0 && b[3] & 0x3e == 0x38 && b[4] & 0xf0 == 0
        };
        if !vale {
            return;
        }
        let mut dedos = usize::from(b[0] >> 6);
        let mut puntos = [Punto::default(); panel::DEDOS];
        match dedos {
            1 | 3 => {
                if dedos == 3 && b[3] & 0x80 != 0 {
                    dedos = 4;
                }
                puntos = [self.completo(); panel::DEDOS];
            }
            2 => {
                // Las dos a un cuarto de resolución.
                for (i, base) in [0usize, 3].into_iter().enumerate() {
                    let x = (i32::from(b[base] & 0x10) << 4 | i32::from(b[base + 1])) << 2;
                    let y = (i32::from(b[base] & 0x20) << 3 | i32::from(b[base + 2])) << 2;
                    puntos[i] = Punto { x, y: self.voltear(y), presion: 127 * 257, ancho: 7, palma: false };
                }
            }
            _ => {}
        }
        self.botones_normales(aparato, b[0], salida);
        self.seguidor.informar(aparato, &puntos[..dedos.min(panel::DEDOS)], salida);
    }

    fn v3(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        if b[..6] == [0xc4, 0xff, 0xff, 0x02, 0xff, 0xff] {
            return;
        }
        let cabeza = if self.datos.crc {
            match b[3] & 0x09 {
                0x08 => true,
                0x09 => false,
                _ => return,
            }
        } else if b[0] & 0x0c == 0x04 && b[3] & 0xcf == 0x02 {
            true
        } else if b[0] & 0x0c == 0x0c && b[3] & 0xce == 0x0c {
            false
        } else {
            if b[3] & 0x0f == 0x06 {
                self.palanca(aparato, salida);
            }
            return;
        };
        let dedos = usize::from(b[0] >> 6);
        let actual = self.completo();
        if dedos == 2 && cabeza {
            self.primero = Some(actual);
            return;
        }
        let mut puntos = [actual; panel::DEDOS];
        if dedos == 2 {
            puntos[0] = self.primero.take().unwrap_or(actual);
        }
        self.botones_normales(aparato, b[0], salida);
        self.seguidor.informar(aparato, &puntos[..dedos.min(panel::DEDOS)], salida);
    }

    fn v4(&mut self, aparato: u16, salida: &mut Salida) {
        let b = self.paquete.b;
        if self.datos.palanca() && b[3] & 0x0f == 0x06 {
            self.palanca(aparato, salida);
            return;
        }
        let sano = if self.datos.crc {
            b[3] & 0x08 == 0
        } else if self.datos.version >> 16 & 0x0f == 7 && self.datos.muestra[1] == 0x2a {
            b[3] & 0x1c == 0x10
        } else {
            b[0] & 0x08 == 0 && b[3] & 0x1c == 0x10
        };
        if !sano {
            return;
        }
        // El número de dedo, desde 1 en el paquete.
        let numero = |v: u8| usize::from(v >> 5).checked_sub(1).filter(|i| *i < 5);
        match b[3] & 0x03 {
            // Estado: qué dedos siguen.
            0 => {
                for (i, d) in self.dedos.iter_mut().enumerate() {
                    if b[1] & 1 << i == 0 {
                        d.tocando = false;
                    }
                }
            }
            // Cabeza: la posición de uno.
            1 => {
                let Some(i) = numero(b[3]) else { return };
                let p = self.completo();
                self.dedos[i] = Dedo {
                    x: p.x,
                    y: p.y,
                    presion: p.presion,
                    ancho: i32::from(b[0] >> 4).saturating_mul(self.datos.ancho_traza),
                    tocando: true,
                };
            }
            // Movimiento: desplazamientos de hasta dos.
            2 => {
                let peso = if b[0] & 0x10 != 0 { 5 } else { 1 };
                for (quien, dx, dy) in [(numero(b[0]), b[1], b[2]), (numero(b[3]), b[4], b[5])] {
                    let Some(d) = quien.map(|i| &mut self.dedos[i]) else { continue };
                    d.x = d.x.saturating_add(i32::from(dx as i8) * peso);
                    d.y = d.y.saturating_sub(i32::from(dy as i8) * peso);
                }
            }
            _ => return,
        }
        self.botones_normales(aparato, b[0], salida);
        let dedos: Vec<Contacto> = self
            .dedos
            .iter()
            .enumerate()
            .filter(|(_, d)| d.tocando)
            .map(|(i, d)| Contacto {
                id: i as u32,
                x: d.x,
                y: d.y,
                presion: d.presion,
                ancho: d.ancho,
                alto: d.ancho,
                tocando: true,
                confianza: true,
            })
            .collect();
        if !dedos.is_empty() || self.habia {
            self.habia = !dedos.is_empty();
            salida.push((aparato, Suceso::Contactos { dedos, reloj_us: None }));
        }
    }
}

impl Protocolo for Elan {
    fn aparato(&self) -> InfoAparato {
        let d = &self.datos;
        let mut botones = Vec::from([boton::IZQUIERDO]);
        if !d.clickpad() {
            botones.push(boton::DERECHO);
        }
        if d.palanca() {
            botones.push(boton::MEDIO);
        }
        panel::aparato(&Ficha {
            nombre: match d.hardware {
                1 => "panel Elan v1",
                2 => "panel Elan v2",
                3 => "panel Elan v3",
                _ => "panel Elan v4",
            },
            limites: d.limites,
            contactos: if d.hardware == 1 { 3 } else { 5 },
            clickpad: d.clickpad(),
            presion: d.hardware >= 3 || d.con_presion(),
            tamano: d.hardware == 4,
            con_puntero: d.palanca(),
            botones: &botones,
        })
    }

    fn byte(&mut self, byte: u8, aparato: u16, salida: &mut Salida) {
        let largo = if self.datos.hardware == 1 { 4 } else { 6 };
        if self.paquete.agregar(byte) < largo {
            return;
        }
        self.paquete.vaciar();
        match self.datos.hardware {
            1 => self.v1(aparato, salida),
            2 => self.v2(aparato, salida),
            3 => self.v3(aparato, salida),
            _ => self.v4(aparato, salida),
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
        self.seguidor.olvidar();
        self.dedos = [Dedo::default(); 5];
        self.primero = None;
        self.solos = 0;
        self.habia = false;
        self.datos = interrogar(puerto)?;
        modo_absoluto(puerto, &self.datos)
    }
}
