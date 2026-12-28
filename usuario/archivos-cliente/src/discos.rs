//! Con qué nombra el protocolo un disco y un tramo suyo. Lo demás de los discos
//! es de `archivos`, que reexporta esto en `archivos::discos`.

/// Qué servicio atiende un disco y con qué número lo conoce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origen {
    /// `InfoAlmacen::id`. Vale mientras siga conectado: `usb` se lo puede dar
    /// después a otro aparato.
    Usb(u32),
    /// `InfoDisco::indice`.
    Interno(u32),
    /// Un volumen que armó `capas` con otros discos: el número de su nodo.
    Armado(u32),
}

impl Origen {
    /// Clase (1 USB, 2 interno, 3 armado) y número, para mandarlo por un canal.
    pub fn numeros(self) -> (u32, u32) {
        match self {
            Origen::Usb(id) => (1, id),
            Origen::Interno(i) => (2, i),
            Origen::Armado(n) => (3, n),
        }
    }

    pub fn de_numeros(clase: u32, numero: u32) -> Option<Origen> {
        match clase {
            1 => Some(Origen::Usb(numero)),
            2 => Some(Origen::Interno(numero)),
            3 => Some(Origen::Armado(numero)),
            _ => None,
        }
    }
}

impl core::fmt::Display for Origen {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Origen::Usb(id) => write!(f, "USB {:#x}", id),
            Origen::Interno(i) => write!(f, "interno {}", i),
            Origen::Armado(n) => write!(f, "armado {}", n),
        }
    }
}

/// El tramo de un disco sobre el que está un montaje.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tramo {
    pub origen: Origen,
    pub primero: u64,
    pub cantidad: u64,
}
