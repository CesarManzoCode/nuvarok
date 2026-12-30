//! La paleta y los colores de siempre: los configurados y los que un programa
//! cambia al vuelo (`OSC 4`, `10`, `11`, `12`, `17`, `19` y sus `1xx`).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use super::celdas::{Color, PALETA};
use super::Rejilla;

/// Con qué se resuelven los colores de una celda.
#[derive(Debug)]
pub(super) struct Tintas {
    pub paleta: Box<[u32; 256]>,
    /// La configurada, a la que se vuelve con `OSC 104`.
    base: Box<[u32; 256]>,
    /// Lo que puso un programa: frente, fondo, cursor, selección y su texto.
    pub puestos: [Option<u32>; 5],
    /// Opacidad del texto tenue, en por ciento.
    pub tenue: u32,
    /// Contraste mínimo, en centésimas (100 = no se toca).
    pub contraste: u32,
    pub negrita_brillante: bool,
}

pub const FRENTE: usize = 0;
pub const FONDO: usize = 1;
pub const CURSOR: usize = 2;
pub const SELECCION: usize = 3;
pub const SELECCION_TEXTO: usize = 4;

/// La paleta de fábrica: los 16 de la consola, el cubo y los grises.
pub fn paleta_de_fabrica() -> [u32; 256] {
    let mut p = [0; 256];
    for (i, c) in p.iter_mut().enumerate() {
        *c = if i < 16 { PALETA[i] } else { Color::Indice(i as u8).argb(0) };
    }
    p
}

impl Default for Tintas {
    fn default() -> Tintas {
        Tintas {
            paleta: Box::new(paleta_de_fabrica()),
            base: Box::new(paleta_de_fabrica()),
            puestos: [None; 5],
            tenue: 50,
            contraste: 100,
            negrita_brillante: true,
        }
    }
}

/// `de` hacia `a` en `p` por ciento, opaco.
pub fn mezcla_por_ciento(de: u32, a: u32, p: u32) -> u32 {
    let p = p.min(100);
    let canal = |s: u32| ((de >> s & 255) * (100 - p) + (a >> s & 255) * p) / 100;
    0xff00_0000 | canal(16) << 16 | canal(8) << 8 | canal(0)
}

/// Luminancia relativa aproximada, de 0 a 65025 (el cuadrado hace de gamma 2).
fn luz(c: u32) -> u64 {
    let canal = |s: u32| u64::from(c >> s & 255) * u64::from(c >> s & 255);
    (canal(16) * 2126 + canal(8) * 7152 + canal(0) * 722) / 10_000
}

/// Si el contraste entre los dos no llega a `minimo` (en centésimas), acerca
/// `frente` a blanco o a negro hasta que llegue.
pub fn contrastar(frente: u32, fondo: u32, minimo: u32) -> u32 {
    let llega = |f: u32| {
        let (a, b) = (luz(f), luz(fondo));
        // (claro + 0,05) / (oscuro + 0,05)
        (a.max(b) + 3251) * 100 >= (a.min(b) + 3251) * u64::from(minimo)
    };
    if llega(frente) {
        return frente;
    }
    let hacia = if luz(fondo) < 65025 * 18 / 100 { 0xffff_ffff } else { 0xff00_0000 };
    (1..=10).map(|k| mezcla_por_ciento(frente, hacia, k * 10)).find(|&c| llega(c)).unwrap_or(hacia)
}

/// `rgb:RR/GG/BB` (de 1 a 4 cifras por canal) o `#RRGGBB`.
pub fn leer_color(t: &str) -> Option<u32> {
    let junto = |r: u32, g: u32, b: u32| 0xff00_0000 | r << 16 | g << 8 | b;
    if let Some(h) = t.strip_prefix('#') {
        if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return u32::from_str_radix(h, 16).ok().map(|v| 0xff00_0000 | v);
    }
    let mut partes = t.strip_prefix("rgb:")?.split('/').map(|p| {
        if p.is_empty() || p.len() > 4 {
            return None;
        }
        let v = u32::from_str_radix(p, 16).ok()?;
        Some(v * 255 / ((1 << (4 * p.len())) - 1))
    });
    let (r, g, b) = (partes.next()??, partes.next()??, partes.next()??);
    partes.next().is_none().then(|| junto(r, g, b))
}

fn escrito(c: u32) -> String {
    let [_, r, g, b] = c.to_be_bytes();
    format!("rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}")
}

impl Rejilla {
    /// La paleta configurada; lo que un programa cambió se olvida.
    pub fn poner_paleta(&mut self, paleta: &[u32; 256]) {
        if *self.tintas.base != *paleta {
            *self.tintas.base = *paleta;
            *self.tintas.paleta = *paleta;
            self.cambio_de_colores = true;
        }
    }

    /// Opacidad del texto tenue (por ciento), contraste mínimo (centésimas) y si
    /// la negrita usa los colores brillantes.
    pub fn poner_texto(&mut self, tenue: u32, contraste: u32, negrita_brillante: bool) {
        (self.tintas.tenue, self.tintas.contraste) = (tenue.min(100), contraste.clamp(100, 2100));
        self.tintas.negrita_brillante = negrita_brillante;
    }

    /// El color de siempre del texto y el del fondo que rigen.
    pub fn frente_y_fondo(&self) -> (u32, u32) {
        let p = &self.tintas.puestos;
        (p[FRENTE].unwrap_or(self.propio_frente), p[FONDO].unwrap_or(self.propio_fondo))
    }

    /// El color de la paleta.
    pub fn de_paleta(&self, i: u8) -> u32 {
        self.tintas.paleta[usize::from(i)]
    }

    /// Lo que un programa puso al vuelo para el cursor y la selección (fondo y
    /// texto).
    pub fn colores_puestos(&self) -> (Option<u32>, Option<u32>, Option<u32>) {
        let p = &self.tintas.puestos;
        (p[CURSOR], p[SELECCION], p[SELECCION_TEXTO])
    }

    /// Si los colores cambiaron desde la última vez (hay que repintar entero).
    pub fn cambiaron_colores(&mut self) -> bool {
        core::mem::take(&mut self.cambio_de_colores)
    }

    /// `OSC 4`, `10`–`19`, `104` y `110`–`119`. `false` si no es de colores.
    pub(super) fn orden_de_color(&mut self, numero: u32, texto: &str) -> bool {
        let cual = |n: u32| match n {
            10 => Some(FRENTE),
            11 => Some(FONDO),
            12 => Some(CURSOR),
            17 => Some(SELECCION),
            19 => Some(SELECCION_TEXTO),
            _ => None,
        };
        let cambiar = self.capacidades.colores;
        match numero {
            4 => {
                let mut partes = texto.split(';');
                while let (Some(i), Some(v)) = (partes.next(), partes.next()) {
                    let Ok(i) = i.parse::<u8>() else { continue };
                    if v == "?" {
                        let s = format!("\x1b]4;{};{}\x1b\\", i, escrito(self.tintas.paleta[usize::from(i)]));
                        self.responder(&s);
                    } else if cambiar && let Some(c) = leer_color(v) {
                        self.tintas.paleta[usize::from(i)] = c;
                        self.cambio_de_colores = true;
                    }
                }
            }
            10..=19 => {
                // Varios seguidos cambian los que siguen a `numero`.
                for (n, v) in (numero..=19).zip(texto.split(';')) {
                    let Some(k) = cual(n) else { continue };
                    if v == "?" {
                        let (frente, fondo) = self.frente_y_fondo();
                        let actual = self.tintas.puestos[k].unwrap_or(match k {
                            FONDO | SELECCION_TEXTO => fondo,
                            _ => frente,
                        });
                        let s = format!("\x1b]{};{}\x1b\\", n, escrito(actual));
                        self.responder(&s);
                    } else if cambiar && let Some(c) = leer_color(v) {
                        self.tintas.puestos[k] = Some(c);
                        self.cambio_de_colores = true;
                    }
                }
            }
            104 => {
                if texto.is_empty() {
                    *self.tintas.paleta = *self.tintas.base;
                } else {
                    for i in texto.split(';').filter_map(|i| i.parse::<u8>().ok()) {
                        self.tintas.paleta[usize::from(i)] = self.tintas.base[usize::from(i)];
                    }
                }
                self.cambio_de_colores = true;
            }
            110..=119 => {
                if let Some(k) = cual(numero - 100) {
                    self.tintas.puestos[k] = None;
                    self.cambio_de_colores = true;
                }
            }
            _ => return false,
        }
        true
    }
}
