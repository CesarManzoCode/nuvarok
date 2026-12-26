//! Voz por BR/EDR: enlaces SCO y eSCO (volumen 4, parte E, 7.1.26). Las
//! combinaciones de paquetes, latencia y reenvíos son las de los perfiles de
//! manos libres (S3 a D0 para CVSD, T2 y T1 para mSBC).

use crate::datos::juntar;
use crate::hci::{Hci, orden};

/// Lo que viaja por el aire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecVoz {
    /// 8 kHz: el controlador codifica muestras de 16 bits.
    Cvsd,
    /// El anfitrión manda la voz ya codificada (mSBC).
    Transparente,
}

impl CodecVoz {
    fn ajuste(self) -> u16 {
        match self {
            CodecVoz::Cvsd => 0x0060,
            CodecVoz::Transparente => 0x0003,
        }
    }
}

/// `(tipos de paquete, latencia máxima, reenvíos)`, de mejor a peor.
const CVSD: [(u16, u16, u8); 5] =
    [(0x0380, 0x000a, 1), (0x0380, 0x0007, 1), (0x03c8, 0x0007, 1), (0x03c4, 0xffff, 1), (0x03c1, 0xffff, 1)];
const MSBC: [(u16, u16, u8); 2] = [(0x0380, 0x000d, 2), (0x03c8, 0x0008, 2)];
/// Bytes por segundo en cada sentido.
const ANCHO: u32 = 8000;

fn combinacion(codec: CodecVoz, intento: usize) -> Option<(u16, u16, u8)> {
    match codec {
        CodecVoz::Cvsd => CVSD.get(intento).copied(),
        CodecVoz::Transparente => MSBC.get(intento).copied(),
    }
}

fn parametros(codec: CodecVoz, (tipos, latencia, reenvios): (u16, u16, u8)) -> [u8; 15] {
    let mut p = [0u8; 15];
    p[..4].copy_from_slice(&ANCHO.to_le_bytes());
    p[4..8].copy_from_slice(&ANCHO.to_le_bytes());
    p[8..10].copy_from_slice(&latencia.to_le_bytes());
    p[10..12].copy_from_slice(&codec.ajuste().to_le_bytes());
    p[12] = reenvios;
    p[13..].copy_from_slice(&tipos.to_le_bytes());
    p
}

/// Pide la voz sobre el enlace `acl`; `false` si ya no quedan combinaciones.
pub fn pedir(hci: &mut Hci, acl: u16, codec: CodecVoz, intento: usize) -> bool {
    let Some(c) = combinacion(codec, intento) else { return false };
    hci.mandar(orden::SETUP_SYNCHRONOUS, &juntar(&[&acl.to_le_bytes(), &parametros(codec, c)]));
    true
}

/// Acepta la voz que pide el otro.
pub fn aceptar(hci: &mut Hci, direccion: &[u8; 6], codec: CodecVoz) {
    let c = match codec {
        // Lo que proponga el otro.
        CodecVoz::Cvsd => (0x003f, 0xffff, 0xff),
        CodecVoz::Transparente => MSBC[0],
    };
    hci.mandar(orden::ACCEPT_SYNCHRONOUS, &juntar(&[direccion, &parametros(codec, c)]));
}

pub fn rechazar(hci: &mut Hci, direccion: &[u8; 6]) {
    // Sin recursos.
    hci.mandar(orden::REJECT_SYNCHRONOUS, &juntar(&[direccion, &[0x0d]]));
}
