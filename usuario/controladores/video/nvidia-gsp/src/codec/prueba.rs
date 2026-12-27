//! Un video de un cuadro cuyos puntos se saben: va sin comprimir dentro del
//! flujo, así que lo que salga tiene que ser igual.

use alloc::vec::Vec;

pub const LADO: u32 = 64;

struct Escritor {
    datos: Vec<u8>,
    /// Bits puestos en el último byte.
    bits: u32,
}

impl Escritor {
    fn n(&mut self, v: u32, cuantos: u32) {
        for k in (0..cuantos).rev() {
            if self.bits % 8 == 0 {
                self.datos.push(0);
                self.bits = 0;
            }
            if let Some(b) = self.datos.last_mut() {
                *b |= ((v >> k & 1) as u8) << (7 - self.bits);
            }
            self.bits += 1;
        }
    }

    fn ue(&mut self, v: u32) {
        let bits = 32 - (v + 1).leading_zeros();
        self.n(0, bits - 1);
        self.n(v + 1, bits);
    }

    /// Empieza una unidad.
    fn unidad(&mut self, cabecera: u8) {
        self.datos.extend_from_slice(&[0, 0, 0, 1, cabecera]);
        self.bits = 8;
    }

    fn cerrar(&mut self) {
        self.n(1, 1);
        self.bits = 8;
    }
}

/// Lo que vale un punto de luminancia y un par de crominancia. Nunca cero, que
/// en el flujo podría parecer un comienzo.
pub fn luma(x: u32, y: u32) -> u8 {
    (16 + (x * 3 + y * 5) % 200) as u8
}

pub fn croma(x: u32, y: u32) -> [u8; 2] {
    [(40 + (x + y * 2) % 150) as u8, (60 + (x * 2 + y) % 150) as u8]
}

pub fn flujo() -> Vec<u8> {
    let mut e = Escritor { datos: Vec::new(), bits: 8 };
    let bloques = LADO / 16;
    // La secuencia: perfil básico, nivel 3, orden según el número de cuadro.
    e.unidad(0x67);
    e.n(66 << 16 | 0xc0 << 8 | 30, 24);
    for v in [0, 0, 2, 1] {
        e.ue(v);
    }
    e.n(0, 1);
    e.ue(bloques - 1);
    e.ue(bloques - 1);
    // Solo cuadros, directa de 8, sin recorte ni datos de presentación.
    e.n(0b1100, 4);
    e.cerrar();
    // Los parámetros del cuadro, todos en su valor más simple.
    e.unidad(0x68);
    e.ue(0);
    e.ue(0);
    e.n(0, 2);
    for _ in 0..3 {
        e.ue(0);
    }
    e.n(0, 3);
    for _ in 0..3 {
        e.ue(0);
    }
    e.n(0, 3);
    e.cerrar();
    // Un trozo clave con todos sus bloques sin comprimir.
    e.unidad(0x65);
    e.ue(0);
    e.ue(7);
    e.ue(0);
    e.n(0, 4);
    e.ue(0);
    e.n(0, 2);
    e.ue(0);
    for b in 0..bloques * bloques {
        let (bx, by) = (b % bloques, b / bloques);
        e.ue(25);
        // Los puntos empiezan en un byte entero.
        e.bits = 8;
        for n in 0..256 {
            e.datos.push(luma(bx * 16 + n % 16, by * 16 + n / 16));
        }
        for cual in 0..2 {
            for n in 0..64 {
                e.datos.push(croma(bx * 8 + n % 8, by * 8 + n / 8)[cual]);
            }
        }
    }
    e.cerrar();
    e.datos
}
