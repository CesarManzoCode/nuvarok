//! De los códigos de un teclado PS/2 (juegos 1, 2 y 3) a teclas por su uso de
//! HID. El juego 1 es el que sale cuando el i8042 traduce.

use crate::tablas::{DE_JUEGO_1_A_2, JUEGO_2, JUEGO_2_E0, JUEGO_3};

/// Lo que dice un byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tecla {
    /// Página de HID, uso y si se pulsó.
    Cambio(u16, u16, bool),
    /// La tecla Pausa, que no avisa al soltarse: pulsar y soltar.
    Pausa,
    /// Las de idioma coreano, que solo avisan al pulsarse.
    Golpe(u16),
}

const PAGINA_TECLADO: u16 = 0x07;
const PAUSA: u16 = 0x48;

#[derive(Default)]
pub struct Decodificador {
    /// 1, 2 o 3.
    juego: u8,
    extendida: bool,
    soltando: bool,
    /// Bytes que faltan de la secuencia de Pausa.
    saltar: u8,
    /// Apretadas, para no dar por nueva una repetición del teclado.
    apretadas: [u64; 8],
}

impl Decodificador {
    pub fn nuevo(juego: u8) -> Decodificador {
        Decodificador { juego, ..Decodificador::default() }
    }

    /// Olvida lo que estaba a medias y lo apretado.
    pub fn olvidar(&mut self) {
        *self = Decodificador::nuevo(self.juego);
    }

    pub fn byte(&mut self, mut b: u8) -> Option<Tecla> {
        if self.saltar > 0 {
            self.saltar -= 1;
            return (self.saltar == 0).then_some(Tecla::Pausa);
        }
        // Errores y respuestas sueltas: no son teclas.
        if matches!(b, 0x00 | 0xfa | 0xfc..=0xff) {
            self.extendida = false;
            self.soltando = false;
            return None;
        }
        match b {
            0xe0 if self.juego != 3 => {
                self.extendida = true;
                return None;
            }
            // E1 14 77 E1 F0 14 F0 77 en el juego 2; E1 1D 45 E1 9D C5 en el 1.
            0xe1 if self.juego != 3 => {
                self.saltar = if self.juego == 1 { 5 } else { 7 };
                return None;
            }
            0xf0 if self.juego != 1 => {
                self.soltando = true;
                return None;
            }
            0xf1 | 0xf2 if self.juego == 2 && !self.soltando => {
                return Some(Tecla::Golpe(if b == 0xf2 { 0x90 } else { 0x91 }));
            }
            _ => {}
        }
        let mut soltando = core::mem::take(&mut self.soltando);
        let extendida = core::mem::take(&mut self.extendida);
        let juego = if self.juego == 1 {
            soltando = b & 0x80 != 0;
            b = DE_JUEGO_1_A_2[usize::from(b & 0x7f)];
            2
        } else {
            self.juego
        };
        let (pagina, uso) = if juego == 3 {
            (PAGINA_TECLADO, u16::from(*JUEGO_3.get(usize::from(b))?))
        } else if extendida {
            // Lo que no está (los desplazamientos falsos de Impr Pant y de las
            // flechas, E0 12 y E0 59) se calla. Ctrl+Pausa llega como E0 7E.
            if b == 0x7e {
                return (!soltando).then_some(Tecla::Golpe(PAUSA));
            }
            JUEGO_2_E0.iter().find(|t| t.0 == b).map(|t| (t.1, t.2))?
        } else {
            (PAGINA_TECLADO, u16::from(*JUEGO_2.get(usize::from(b))?))
        };
        if uso == 0 {
            return None;
        }
        // Solo las de la página de teclado caben en el mapa; las demás pasan.
        if pagina == PAGINA_TECLADO {
            let (celda, bit) = (usize::from(uso >> 6 & 7), 1u64 << (uso & 63));
            let estaba = self.apretadas[celda] & bit != 0;
            if estaba != soltando {
                return None;
            }
            self.apretadas[celda] ^= bit;
        }
        Some(Tecla::Cambio(pagina, uso, !soltando))
    }
}
