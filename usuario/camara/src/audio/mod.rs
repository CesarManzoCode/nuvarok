//! El audio de la televisión, a PCM de 16 bits en estéreo: MPEG capa II (lo de
//! DVB) y AC-3 (lo de ATSC). AAC y E-AC-3 no están.

mod ac3;
mod ac3_tablas;
mod mp2;
mod mp2_tablas;

use alloc::boxed::Box;
use alloc::vec::Vec;

/// Lo que se junta sin encontrar una trama antes de tirarlo.
const TOPE: usize = 64 * 1024;

/// Bits de más significativo a menos; más allá del final salen ceros.
struct Bits<'a> {
    d: &'a [u8],
    en: usize,
}

impl<'a> Bits<'a> {
    fn nuevo(d: &'a [u8]) -> Bits<'a> {
        Bits { d, en: 0 }
    }

    /// Hasta 32.
    fn leer(&mut self, n: u32) -> u32 {
        let mut v = 0;
        for _ in 0..n {
            let byte = self.d.get(self.en / 8).copied().unwrap_or(0);
            v = v << 1 | u32::from(byte >> (7 - self.en % 8) & 1);
            self.en += 1;
        }
        v
    }

    fn saltar(&mut self, n: usize) {
        self.en = self.en.saturating_add(n);
    }

    /// Se pidió más de lo que había.
    fn agotado(&self) -> bool {
        self.en > self.d.len() * 8
    }
}

/// `core` no trae coseno: la serie, tras reducir a ±π.
fn coseno(x: f32) -> f32 {
    use core::f32::consts::{PI, TAU};
    let mut r = x % TAU;
    if r > PI {
        r -= TAU;
    } else if r < -PI {
        r += TAU;
    }
    let (mut termino, mut suma) = (1.0, 1.0);
    for i in 1..10 {
        termino *= -r * r / ((2 * i - 1) * (2 * i)) as f32;
        suma += termino;
    }
    suma
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Norma {
    Mpeg,
    Ac3,
}

impl Norma {
    /// La de un flujo de la PMT, por su `stream_type` y sus descriptores (DVB
    /// lleva AC-3 como datos privados con el descriptor 0x6a).
    pub fn de_flujo(tipo: u8, descriptores: &[u8]) -> Option<Norma> {
        match tipo {
            0x03 | 0x04 => Some(Norma::Mpeg),
            0x81 => Some(Norma::Ac3),
            0x06 if descriptores.contains(&0x6a) => Some(Norma::Ac3),
            _ => None,
        }
    }
}

enum Motor {
    Mpeg(Box<mp2::Mp2>),
    Ac3(Box<ac3::Ac3>),
}

/// Lo decodificado de una llamada.
#[derive(Default)]
pub struct Pcm {
    pub frecuencia: u32,
    /// Izquierda y derecha intercaladas.
    pub muestras: Vec<i16>,
}

pub struct Decodificador {
    motor: Motor,
    resto: Vec<u8>,
    /// La trama anterior terminó donde empezaba la siguiente.
    enganchado: bool,
    /// El último fallo, para mostrarlo.
    pub fallo: Option<&'static str>,
}

impl Decodificador {
    pub fn nuevo(norma: Norma) -> Decodificador {
        let motor = match norma {
            Norma::Mpeg => Motor::Mpeg(Box::default()),
            Norma::Ac3 => Motor::Ac3(Box::default()),
        };
        Decodificador { motor, resto: Vec::new(), enganchado: false, fallo: None }
    }

    /// El largo y la frecuencia de la trama que empiece en `d`.
    fn cabecera(&self, d: &[u8]) -> Option<(usize, u32)> {
        match self.motor {
            Motor::Mpeg(_) => mp2::cabecera(d).map(|c| (c.largo, c.frecuencia)),
            Motor::Ac3(_) => ac3::cabecera(d),
        }
    }

    /// Bytes del flujo elemental; lo decodificado se añade a `pcm`. Si cambia la
    /// frecuencia, lo anterior de `pcm` se descarta.
    pub fn alimentar(&mut self, es: &[u8], pcm: &mut Pcm) {
        self.resto.extend_from_slice(es);
        let mut desde = 0;
        while let Some(d) = self.resto.get(desde..) {
            // La cabecera más larga que se mira.
            if d.len() < 8 {
                break;
            }
            let Some((largo, frecuencia)) = self.cabecera(d).filter(|c| c.0 >= 8) else {
                desde += 1;
                self.enganchado = false;
                continue;
            };
            if d.len() < largo {
                break;
            }
            // Sin estar enganchado, una marca suelta no basta: detrás tiene que
            // venir otra trama o nada.
            let sigue = &d[largo..];
            if !self.enganchado && sigue.len() >= 8 && self.cabecera(sigue).is_none() {
                desde += 1;
                continue;
            }
            if frecuencia != pcm.frecuencia {
                pcm.muestras.clear();
                pcm.frecuencia = frecuencia;
            }
            let trama = &d[..largo];
            let hecho = match &mut self.motor {
                Motor::Mpeg(m) => m.trama(trama, &mut pcm.muestras),
                Motor::Ac3(m) => m.trama(trama, &mut pcm.muestras),
            };
            self.enganchado = hecho.is_ok();
            if let Err(e) = hecho {
                self.fallo = Some(e);
            }
            desde += largo;
        }
        self.resto.drain(..desde.min(self.resto.len()));
        if self.resto.len() > TOPE {
            self.resto.clear();
            self.enganchado = false;
        }
    }
}
