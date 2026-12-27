//! Del flujo de bytes MIDI 1.0 a paquetes USB-MIDI y a UMP, y de vuelta.
//! Fuentes: MIDI 1.0 sobre USB (midi10, cap. 4) y el formato UMP.

use alloc::vec::Vec;

/// Un mensaje MIDI 1.0 ya entero, o un paso de un mensaje exclusivo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mensaje {
    /// Los bytes y cuántos valen (de canal, comunes o de tiempo real).
    Corto([u8; 3], usize),
    ExclusivoInicio,
    Exclusivo(u8),
    ExclusivoFin,
}

/// Arma mensajes con los bytes que van llegando: estado corriente, mensajes de
/// tiempo real en medio de otros y exclusivos partidos entre escrituras.
#[derive(Clone, Copy, Default)]
pub struct Ensamblador {
    estado: u8,
    datos: [u8; 2],
    cuantos: usize,
    exclusivo: bool,
}

/// Bytes de datos que siguen a un estado.
fn largo_datos(estado: u8) -> usize {
    match estado {
        0x80..=0xbf | 0xe0..=0xef | 0xf2 => 2,
        0xc0..=0xdf | 0xf1 | 0xf3 => 1,
        _ => 0,
    }
}

impl Ensamblador {
    pub fn byte(&mut self, b: u8, sale: &mut Vec<Mensaje>) {
        match b {
            0xf8..=0xff => sale.push(Mensaje::Corto([b, 0, 0], 1)),
            0xf0 => {
                self.exclusivo = true;
                self.estado = 0;
                sale.push(Mensaje::ExclusivoInicio);
            }
            0xf7 => {
                if self.exclusivo {
                    sale.push(Mensaje::ExclusivoFin);
                }
                self.exclusivo = false;
                self.estado = 0;
            }
            0x80..=0xf6 => {
                // Un estado nuevo corta un exclusivo sin final.
                if self.exclusivo {
                    sale.push(Mensaje::ExclusivoFin);
                }
                self.exclusivo = false;
                self.cuantos = 0;
                self.estado = b;
                if b == 0xf6 {
                    sale.push(Mensaje::Corto([b, 0, 0], 1));
                    self.estado = 0;
                } else if largo_datos(b) == 0 {
                    // 0xF4 y 0xF5 no están definidos.
                    self.estado = 0;
                }
            }
            _ if self.exclusivo => sale.push(Mensaje::Exclusivo(b)),
            _ if self.estado != 0 => {
                let n = largo_datos(self.estado);
                if let Some(d) = self.datos.get_mut(self.cuantos) {
                    *d = b;
                }
                self.cuantos += 1;
                if self.cuantos >= n {
                    let mut m = [self.estado, self.datos[0], 0];
                    if n == 2 {
                        m[2] = self.datos[1];
                    }
                    sale.push(Mensaje::Corto(m, n + 1));
                    self.cuantos = 0;
                    // Solo los de canal dejan estado corriente.
                    if self.estado >= 0xf0 {
                        self.estado = 0;
                    }
                }
            }
            _ => {}
        }
    }
}

// --- USB-MIDI 1.0 ---------------------------------------------------------------------------

/// Bytes que lleva cada número de índice de código (CIN).
const LARGO_CIN: [usize; 16] = [0, 0, 2, 3, 3, 1, 2, 3, 3, 3, 3, 3, 2, 2, 3, 1];

/// Los bytes MIDI de un paquete de 4 y su cable.
pub fn de_paquete(p: [u8; 4]) -> (u8, Vec<u8>) {
    let n = LARGO_CIN[usize::from(p[0] & 0x0f)];
    (p[0] >> 4, Vec::from(&p[1..1 + n]))
}

/// Empaqueta los mensajes de un cable; guarda lo que de un exclusivo no llena
/// todavía un paquete.
#[derive(Default)]
pub struct Empaquetador {
    exclusivo: [u8; 3],
    cuantos: usize,
}

impl Empaquetador {
    pub fn mensaje(&mut self, cable: u8, m: Mensaje, sale: &mut Vec<u8>) {
        let c = cable << 4;
        match m {
            Mensaje::Corto(b, n) => {
                let cin = match (b[0], n) {
                    (0x80..=0xef, _) => b[0] >> 4,
                    (0xf6, _) => 0x5,
                    (0xf8..=0xff, _) => 0xf,
                    (_, 2) => 0x2,
                    _ => 0x3,
                };
                sale.extend_from_slice(&[c | cin, b[0], b[1], b[2]]);
            }
            Mensaje::ExclusivoInicio => {
                self.exclusivo[0] = 0xf0;
                self.cuantos = 1;
            }
            Mensaje::Exclusivo(b) => {
                if self.cuantos >= 3 {
                    let e = self.exclusivo;
                    sale.extend_from_slice(&[c | 0x4, e[0], e[1], e[2]]);
                    self.cuantos = 0;
                }
                self.exclusivo[self.cuantos] = b;
                self.cuantos += 1;
            }
            Mensaje::ExclusivoFin => {
                if self.cuantos >= 3 {
                    let e = self.exclusivo;
                    sale.extend_from_slice(&[c | 0x4, e[0], e[1], e[2]]);
                    self.cuantos = 0;
                }
                let mut e = [0u8; 3];
                e[..self.cuantos].copy_from_slice(&self.exclusivo[..self.cuantos]);
                e[self.cuantos] = 0xf7;
                let cin = [0x5, 0x6, 0x7][self.cuantos];
                sale.extend_from_slice(&[c | cin, e[0], e[1], e[2]]);
                self.cuantos = 0;
            }
        }
    }
}

// --- UMP ------------------------------------------------------------------------------------

/// Palabras de cada tipo de paquete UMP (los 4 bits altos de la primera).
const PALABRAS: [usize; 16] = [1, 1, 1, 2, 2, 4, 1, 1, 2, 2, 2, 3, 3, 4, 4, 4];

pub fn palabras(primera: u32) -> usize {
    PALABRAS[(primera >> 28) as usize]
}

fn repetir7_16(v: u8) -> u16 {
    let base = u16::from(v) << 9;
    if v <= 0x40 {
        return base;
    }
    let r = u16::from(v & 0x3f);
    base | (r << 3) | (r >> 3)
}

fn repetir7_32(v: u8) -> u32 {
    let base = u32::from(v) << 25;
    if v <= 0x40 {
        return base;
    }
    let r = u32::from(v & 0x3f);
    base | (r << 19) | (r << 13) | (r << 7) | (r << 1) | (r >> 5)
}

fn repetir14_32(v: u16) -> u32 {
    let base = u32::from(v) << 18;
    if v <= 0x2000 {
        return base;
    }
    let r = u32::from(v & 0x1fff);
    base | (r << 5) | (r >> 8)
}

/// Lo que de un canal MIDI 1.0 hace falta recordar para armar un mensaje MIDI
/// 2.0: banco, y el parámetro registrado o no registrado elegido.
#[derive(Clone, Copy, Default)]
struct Canal {
    banco: Option<(u8, u8)>,
    /// `true` si es registrado (RPN), y sus dos números.
    parametro: Option<(bool, u8, u8)>,
    dato: u8,
}

/// Traduce los mensajes de un grupo a UMP, con mensajes de canal de MIDI 1.0 o
/// de 2.0 según el protocolo del bloque.
#[derive(Default)]
pub struct AUmp {
    exclusivo: [u8; 6],
    cuantos: usize,
    empezado: bool,
    canales: [Canal; 16],
}

impl AUmp {
    fn trozo(&mut self, grupo: u8, fin: bool, sale: &mut Vec<u32>) {
        let estado: u32 = match (self.empezado, fin) {
            (false, true) => 0,
            (false, false) => 1,
            (true, false) => 2,
            (true, true) => 3,
        };
        let mut d = [0u8; 6];
        d[..self.cuantos].copy_from_slice(&self.exclusivo[..self.cuantos]);
        let cabeza = 0x3 << 28 | u32::from(grupo) << 24 | estado << 20 | (self.cuantos as u32) << 16;
        sale.push(cabeza | u32::from(d[0]) << 8 | u32::from(d[1]));
        sale.push(u32::from_be_bytes([d[2], d[3], d[4], d[5]]));
        self.cuantos = 0;
        self.empezado = !fin;
    }

    pub fn mensaje(&mut self, grupo: u8, midi2: bool, m: Mensaje, sale: &mut Vec<u32>) {
        let g = u32::from(grupo) << 24;
        match m {
            Mensaje::ExclusivoInicio => {
                self.cuantos = 0;
                self.empezado = false;
            }
            Mensaje::Exclusivo(b) => {
                if self.cuantos >= 6 {
                    self.trozo(grupo, false, sale);
                }
                self.exclusivo[self.cuantos] = b;
                self.cuantos += 1;
            }
            Mensaje::ExclusivoFin => self.trozo(grupo, true, sale),
            Mensaje::Corto(b, _) if b[0] >= 0xf0 => {
                sale.push(0x1 << 28 | g | u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]));
            }
            Mensaje::Corto(b, _) if !midi2 => {
                sale.push(0x2 << 28 | g | u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]));
            }
            Mensaje::Corto(b, _) => self.canal2(g, b, sale),
        }
    }

    fn canal2(&mut self, g: u32, b: [u8; 3], sale: &mut Vec<u32>) {
        let (mut estado, canal) = (b[0] >> 4, b[0] & 0x0f);
        let c = &mut self.canales[usize::from(canal)];
        // Una nota con velocidad 0 es soltarla.
        if estado == 0x9 && b[2] == 0 {
            estado = 0x8;
        }
        let cabeza = |estado: u8, bajo: u32| 0x4 << 28 | g | u32::from(estado) << 20 | u32::from(canal) << 16 | bajo;
        let (primera, segunda) = match estado {
            0x8 | 0x9 => (cabeza(estado, u32::from(b[1]) << 8), u32::from(repetir7_16(b[2])) << 16),
            0xa => (cabeza(estado, u32::from(b[1]) << 8), repetir7_32(b[2])),
            0xb => match b[1] {
                0 => {
                    let lsb = c.banco.map_or(0, |x| x.1);
                    c.banco = Some((b[2], lsb));
                    return;
                }
                32 => {
                    let msb = c.banco.map_or(0, |x| x.0);
                    c.banco = Some((msb, b[2]));
                    return;
                }
                // Elegir el parámetro: 101/100 registrado, 99/98 no registrado.
                n @ (98..=101) => {
                    let registrado = n >= 100;
                    let (mut alto, mut bajo) = c.parametro.filter(|p| p.0 == registrado).map_or((0x7f, 0x7f), |p| (p.1, p.2));
                    if n == 101 || n == 99 {
                        alto = b[2];
                    } else {
                        bajo = b[2];
                    }
                    c.parametro = Some((registrado, alto, bajo));
                    return;
                }
                6 | 38 => {
                    let Some((registrado, alto, bajo)) = c.parametro.filter(|p| (p.1, p.2) != (0x7f, 0x7f)) else { return };
                    // El dato va con el byte alto (6) y el bajo (38).
                    let v = if b[1] == 6 {
                        c.dato = b[2];
                        u16::from(b[2]) << 7
                    } else {
                        u16::from(c.dato) << 7 | u16::from(b[2])
                    };
                    let estado = if registrado { 0x2 } else { 0x3 };
                    (cabeza(estado, u32::from(alto) << 8 | u32::from(bajo)), repetir14_32(v))
                }
                n => (cabeza(estado, u32::from(n) << 8), repetir7_32(b[2])),
            },
            0xc => {
                let (opciones, banco) = c.banco.take().map_or((0, 0), |(a, l)| (1, u32::from(a) << 8 | u32::from(l)));
                (cabeza(estado, opciones), u32::from(b[1]) << 24 | banco)
            }
            0xd => (cabeza(estado, 0), repetir7_32(b[1])),
            0xe => (cabeza(estado, 0), repetir14_32(u16::from(b[1]) | u16::from(b[2]) << 7)),
            _ => return,
        };
        sale.push(primera);
        sale.push(segunda);
    }
}

/// Los bytes MIDI 1.0 de un paquete UMP entero; los que no tienen equivalente
/// no dan nada.
pub fn de_ump(p: &[u32], sale: &mut Vec<u8>) {
    let Some(&w) = p.first() else { return };
    let w1 = p.get(1).copied().unwrap_or(0);
    let [_, estado, d1, d2] = w.to_be_bytes();
    let alto7 = |v: u32| (v >> 25) as u8;
    match w >> 28 {
        1 => match estado {
            0xf1 | 0xf3 => sale.extend_from_slice(&[estado, d1 & 0x7f]),
            0xf2 => sale.extend_from_slice(&[estado, d1 & 0x7f, d2 & 0x7f]),
            0xf6 | 0xf8..=0xff => sale.push(estado),
            _ => {}
        },
        2 => match estado >> 4 {
            0xc | 0xd => sale.extend_from_slice(&[estado, d1 & 0x7f]),
            0x8..=0xe => sale.extend_from_slice(&[estado, d1 & 0x7f, d2 & 0x7f]),
            _ => {}
        },
        3 => {
            let fase = estado >> 4;
            let n = usize::from(estado & 0x0f);
            if fase > 3 || n > 6 {
                return;
            }
            if fase <= 1 {
                sale.push(0xf0);
            }
            let d = [d1, d2, w1.to_be_bytes()[0], w1.to_be_bytes()[1], w1.to_be_bytes()[2], w1.to_be_bytes()[3]];
            sale.extend(d.iter().take(n).map(|b| b & 0x7f));
            if fase == 0 || fase == 3 {
                sale.push(0xf7);
            }
        }
        4 => {
            let canal = estado & 0x0f;
            let e = |e: u8| e << 4 | canal;
            match estado >> 4 {
                0x8 => sale.extend_from_slice(&[e(0x8), d1 & 0x7f, (w1 >> 25) as u8]),
                // En MIDI 1.0 una velocidad 0 soltaría la nota.
                0x9 => sale.extend_from_slice(&[e(0x9), d1 & 0x7f, ((w1 >> 25) as u8).max(1)]),
                0xa => sale.extend_from_slice(&[e(0xa), d1 & 0x7f, alto7(w1)]),
                0xb => sale.extend_from_slice(&[e(0xb), d1 & 0x7f, alto7(w1)]),
                k @ (0x2 | 0x3) => {
                    let (alto, bajo) = if k == 0x2 { (101, 100) } else { (99, 98) };
                    let v = (w1 >> 18) as u16;
                    let cc = e(0xb);
                    sale.extend_from_slice(&[cc, alto, d1 & 0x7f, cc, bajo, d2 & 0x7f]);
                    sale.extend_from_slice(&[cc, 6, (v >> 7) as u8, cc, 38, (v & 0x7f) as u8]);
                }
                0xc => {
                    if d2 & 1 != 0 {
                        let cc = e(0xb);
                        sale.extend_from_slice(&[cc, 0, (w1 >> 8) as u8 & 0x7f, cc, 32, w1 as u8 & 0x7f]);
                    }
                    sale.extend_from_slice(&[e(0xc), (w1 >> 24) as u8 & 0x7f]);
                }
                0xd => sale.extend_from_slice(&[e(0xd), alto7(w1)]),
                0xe => {
                    let v = (w1 >> 18) as u16;
                    sale.extend_from_slice(&[e(0xe), (v & 0x7f) as u8, (v >> 7) as u8]);
                }
                _ => {}
            }
        }
        _ => {}
    }
}
