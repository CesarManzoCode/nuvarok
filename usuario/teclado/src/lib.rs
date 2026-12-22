//! SUSTITUTO del traductor de teclado: lo mínimo para escribir (letras,
//! cifras y las teclas sin carácter). Lo reemplaza la pieza `teclado`.

#![no_std]

extern crate alloc;

use entorno::Tecla;
use usb::{EventoUsb, estado_tecla, modificador, pagina, tipo_evento};

pub struct Teclado;

/// Las distribuciones que hay.
pub fn distribuciones() -> &'static [&'static str] {
    &["latinoamericano", "espanol", "ingles"]
}

impl Teclado {
    pub fn nueva(_distribucion: &str) -> Teclado {
        Teclado
    }

    pub fn traducir(&mut self, e: &EventoUsb) -> Option<Tecla> {
        if e.tipo != tipo_evento::TECLA || e.pagina != pagina::TECLADO {
            return None;
        }
        let hay = |a: u8, b: u8| e.modificadores & (a | b) != 0;
        let mayus = hay(modificador::MAYUS_IZQ, modificador::MAYUS_DER);
        let caracter = match e.codigo {
            c @ 0x04..=0x1d => {
                let base = if mayus { b'A' } else { b'a' };
                Some(char::from(base + (c - 0x04) as u8))
            }
            c @ 0x1e..=0x26 => Some(char::from(b'1' + (c - 0x1e) as u8)),
            0x27 => Some('0'),
            0x2c => Some(' '),
            _ => None,
        };
        Some(Tecla {
            codigo: e.codigo,
            caracter,
            ctrl: hay(modificador::CTRL_IZQ, modificador::CTRL_DER),
            alt: hay(modificador::ALT_IZQ, modificador::ALT_DER),
            mayus,
            superior: hay(modificador::META_IZQ, modificador::META_DER),
            presionada: e.estado != estado_tecla::SOLTADA,
        })
    }
}
