//! El protocolo de teclado de kitty: el programa lo pide con `CSI > n u` y las
//! teclas le llegan como `CSI código;modificadores:suceso;texto u`. Sin pedirlo,
//! todo va como siempre.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use entorno::terminal::{Entrada, Tecla, tecla};

use super::{Rejilla, modo};

/// Lo que pide el programa.
pub const SIN_AMBIGUEDAD: u8 = 1;
pub const SUCESOS: u8 = 2;
pub const TODAS: u8 = 8;
pub const TEXTO: u8 = 16;

const HONDO: usize = 16;

fn numero_de_modificador(codigo: u16) -> Option<u32> {
    // Del control izquierdo (0xe0) a la superior derecha (0xe7).
    const CODIGOS: [u32; 8] = [57442, 57441, 57443, 57444, 57448, 57447, 57449, 57450];
    match codigo {
        0xe0..=0xe7 => Some(CODIGOS[usize::from(codigo - 0xe0)]),
        tecla::BLOQ_MAYUS => Some(57358),
        tecla::BLOQ_DESPL => Some(57359),
        tecla::BLOQ_NUM => Some(57360),
        _ => None,
    }
}

/// Las teclas sin carácter: (número, letra final).
fn funcional(codigo: u16) -> Option<(u32, char)> {
    Some(match codigo {
        tecla::INSERTAR => (2, '~'),
        tecla::SUPRIMIR => (3, '~'),
        tecla::RE_PAG => (5, '~'),
        tecla::AV_PAG => (6, '~'),
        tecla::ARRIBA => (1, 'A'),
        tecla::ABAJO => (1, 'B'),
        tecla::DERECHA => (1, 'C'),
        tecla::IZQUIERDA => (1, 'D'),
        tecla::INICIO => (1, 'H'),
        tecla::FIN => (1, 'F'),
        // F1 a F12.
        0x3a => (1, 'P'),
        0x3b => (1, 'Q'),
        0x3c => (13, '~'),
        0x3d => (1, 'S'),
        0x3e => (15, '~'),
        0x3f => (17, '~'),
        0x40 => (18, '~'),
        0x41 => (19, '~'),
        0x42 => (20, '~'),
        0x43 => (21, '~'),
        0x44 => (23, '~'),
        0x45 => (24, '~'),
        _ => return None,
    })
}

impl Rejilla {
    fn pila(&mut self) -> &mut Vec<u8> {
        let i = usize::from(self.hay(modo::ALTERNA));
        &mut self.teclado[i]
    }

    /// Lo que rige en la pantalla de ahora.
    pub fn banderas_de_teclado(&self) -> u8 {
        self.teclado[usize::from(self.hay(modo::ALTERNA))].last().copied().unwrap_or(0)
    }

    /// `CSI > u`, `CSI < u`, `CSI = u` y `CSI ? u`.
    pub(super) fn orden_de_teclado(&mut self, prefijo: char, a: u32, b: u32) {
        if !self.capacidades.teclado {
            return;
        }
        match prefijo {
            '>' => {
                let pila = self.pila();
                if pila.len() >= HONDO {
                    pila.remove(0);
                }
                pila.push((a & 31) as u8);
            }
            '<' => {
                let pila = self.pila();
                for _ in 0..a.clamp(1, HONDO as u32) {
                    pila.pop();
                }
            }
            '=' => {
                let pila = self.pila();
                let antes = pila.pop().unwrap_or(0);
                let n = (a & 31) as u8;
                pila.push(match b {
                    2 => antes | n,
                    3 => antes & !n,
                    _ => n,
                });
            }
            _ => {
                let s = format!("\x1b[?{}u", self.banderas_de_teclado());
                self.responder(&s);
            }
        }
    }

    /// Lo que hay que mandarle al programa por una tecla; `None` si nada.
    pub fn tecla(&self, t: Tecla) -> Option<Entrada> {
        let banderas = self.banderas_de_teclado();
        if banderas == 0 {
            return (t.presionada && !t.es_modificador()).then_some(Entrada::Tecla(t));
        }
        if !t.presionada && banderas & SUCESOS == 0 {
            return None;
        }
        let todas = banderas & TODAS != 0;
        let mods = 1
            + u32::from(t.mayus)
            + 2 * u32::from(t.alt)
            + 4 * u32::from(t.ctrl)
            + 8 * u32::from(t.superior);
        let suceso = if t.presionada { 1 } else { 3 };
        let con_mods = t.ctrl || t.alt || t.superior;
        let mut s = String::from("\x1b[");
        let cola = |s: &mut String, siempre: bool| {
            if mods > 1 || suceso != 1 || siempre {
                let _ = write!(s, ";{}", mods);
                if suceso != 1 {
                    let _ = write!(s, ":{}", suceso);
                }
            }
        };
        if let Some(n) = numero_de_modificador(t.codigo) {
            if !todas {
                return None;
            }
            let _ = write!(s, "{}", n);
            cola(&mut s, false);
            s.push('u');
        } else if let Some((n, fin)) = funcional(t.codigo) {
            if n != 1 || fin == '~' {
                let _ = write!(s, "{}", n);
                cola(&mut s, false);
            } else if mods > 1 || suceso != 1 {
                s.push('1');
                cola(&mut s, false);
            }
            s.push(fin);
        } else {
            let especial = match t.codigo {
                tecla::ENTRAR => Some(13),
                tecla::ENTRAR_NUM => Some(57414),
                tecla::TABULADOR => Some(9),
                tecla::RETROCESO => Some(127),
                tecla::ESCAPE => Some(27),
                _ => None,
            };
            let numero = match especial {
                Some(n) => {
                    // Intro, tabulador y retroceso solos siguen como siempre.
                    if !todas && !con_mods && !t.mayus && n != 27 {
                        return t.presionada.then_some(Entrada::Tecla(t));
                    }
                    n
                }
                None => {
                    let c = t.caracter?;
                    if !todas && !con_mods {
                        return t.presionada.then_some(Entrada::Tecla(t));
                    }
                    u32::from(c.to_lowercase().next().unwrap_or(c))
                }
            };
            let _ = write!(s, "{}", numero);
            let texto = (banderas & TEXTO != 0 && todas && t.presionada && !con_mods)
                .then_some(t.caracter)
                .flatten()
                .filter(|c| !c.is_control());
            cola(&mut s, texto.is_some());
            if let Some(c) = texto {
                let _ = write!(s, ";{}", u32::from(c));
            }
            s.push('u');
        }
        Some(Entrada::Respuesta(s))
    }
}
