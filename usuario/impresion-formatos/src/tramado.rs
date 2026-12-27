//! De tonos de 8 bits a puntos de 1 bit.
//!
//! Se trabaja en **cobertura** (cuánta tinta: 0 nada, 255 toda) y sale una fila de
//! bits empaquetados, el primero en el bit 7, con 1 = poner tinta.

use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metodo {
    /// Difusión de error de Floyd y Steinberg: fotos y degradados.
    Difusion,
    /// Matriz ordenada de Bayer de 8×8: bordes nítidos, para texto y etiquetas.
    Ordenado,
}

const BAYER: [[u8; 8]; 8] = [
    [0, 32, 8, 40, 2, 34, 10, 42],
    [48, 16, 56, 24, 50, 18, 58, 26],
    [12, 44, 4, 36, 14, 46, 6, 38],
    [60, 28, 52, 20, 62, 30, 54, 22],
    [3, 35, 11, 43, 1, 33, 9, 41],
    [51, 19, 59, 27, 49, 17, 57, 25],
    [15, 47, 7, 39, 13, 45, 5, 37],
    [63, 31, 55, 23, 61, 29, 53, 21],
];

/// El tramado de un plano, fila por fila.
pub struct Tramador {
    metodo: Metodo,
    ancho: usize,
    y: u32,
    /// El error que cae sobre la fila que sigue, con una casilla de margen a cada lado.
    abajo: Vec<i32>,
    actual: Vec<i32>,
}

impl Tramador {
    pub fn nuevo(metodo: Metodo, ancho: usize) -> Tramador {
        Tramador { metodo, ancho, y: 0, abajo: vec![0; ancho.saturating_add(2)], actual: vec![0; ancho.saturating_add(2)] }
    }

    /// Bytes de una fila de salida.
    pub fn bytes(ancho: usize) -> usize {
        ancho.div_ceil(8)
    }

    /// Trama la fila de cobertura `tonos` en `bits` (se reemplaza su contenido).
    pub fn fila(&mut self, tonos: &[u8], bits: &mut Vec<u8>) {
        bits.clear();
        bits.resize(Tramador::bytes(self.ancho), 0);
        core::mem::swap(&mut self.actual, &mut self.abajo);
        self.abajo.iter_mut().for_each(|e| *e = 0);
        let mut arrastre = 0i32;
        for (x, &v) in tonos.iter().take(self.ancho).enumerate() {
            let punto = match self.metodo {
                Metodo::Ordenado => {
                    let umbral = BAYER[(self.y % 8) as usize][x % 8];
                    u32::from(v) * 64 / 256 > u32::from(umbral)
                }
                Metodo::Difusion => {
                    let querido = i32::from(v).saturating_add((self.actual[x + 1].saturating_add(arrastre)) / 16);
                    let punto = querido >= 128;
                    let error = querido.saturating_sub(if punto { 255 } else { 0 }).clamp(-255, 255);
                    arrastre = error * 7;
                    self.abajo[x] += error * 3;
                    self.abajo[x + 1] += error * 5;
                    self.abajo[x + 2] += error;
                    punto
                }
            };
            if punto {
                bits[x / 8] |= 0x80 >> (x % 8);
            }
        }
        self.y = self.y.wrapping_add(1);
    }

    /// Lo mismo desde una fila de gris (0 = negro).
    pub fn fila_gris(&mut self, gris: &[u8], tonos: &mut Vec<u8>, bits: &mut Vec<u8>) {
        tonos.clear();
        tonos.extend(gris.iter().map(|v| 255 - v));
        self.fila(tonos, bits);
    }
}
