//! Un aparato HID que publica un controlador de otra familia, por un canal. No
//! es un bus: lo atiende el propio hilo del que publica.
//!
//! Quien lo toma manda un `PedidoHid` por mensaje y recibe `[RESPUESTA, datos…]`
//! o `[FALLO, texto…]`; los informes de entrada llegan solos como
//! `[INFORME, datos…]`, también entre un pedido y su respuesta. La respuesta a
//! `Descripcion` es fabricante, producto y versión (16 bits cada uno, menor
//! primero) y el descriptor de informes.

use alloc::vec::Vec;

pub const RESPUESTA: u8 = 1;
pub const FALLO: u8 = 2;
pub const INFORME: u8 = 3;

/// Lo que se le pide. `tipo` es el de HID: 1 entrada, 2 salida, 3 característica.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PedidoHid {
    Descripcion,
    Pedir { tipo: u8, id: u8, largo: u16 },
    Poner { tipo: u8, id: u8, datos: Vec<u8> },
    /// Que empiecen a llegar los informes.
    Empezar,
}

impl PedidoHid {
    pub fn armar(&self) -> Vec<u8> {
        match self {
            PedidoHid::Descripcion => alloc::vec![1],
            PedidoHid::Pedir { tipo, id, largo } => {
                let [a, b] = largo.to_le_bytes();
                alloc::vec![2, *tipo, *id, a, b]
            }
            PedidoHid::Poner { tipo, id, datos } => {
                let mut v = alloc::vec![3, *tipo, *id];
                v.extend_from_slice(datos);
                v
            }
            PedidoHid::Empezar => alloc::vec![4],
        }
    }

    pub fn leer(b: &[u8]) -> Option<PedidoHid> {
        Some(match b {
            [1] => PedidoHid::Descripcion,
            [2, tipo, id, a, c] => PedidoHid::Pedir { tipo: *tipo, id: *id, largo: u16::from_le_bytes([*a, *c]) },
            [3, tipo, id, datos @ ..] => PedidoHid::Poner { tipo: *tipo, id: *id, datos: datos.to_vec() },
            [4] => PedidoHid::Empezar,
            _ => return None,
        })
    }
}
