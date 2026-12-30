//! Los iconos dibujados de la barra: programas, salir y la señal del Wi-Fi.

use alloc::vec::Vec;

use dibujo::{Lienzo, Rect};
use letras::imagen::Cuadro;

/// Cómo está el Wi-Fi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Senal {
    SinTarjeta,
    Apagada,
    Problema,
    /// De 0 a 4.
    Barras(u8),
}

pub struct Dibujo {
    pub cuadro: Cuadro,
    pub ancho: u32,
    pub alto: u32,
}

fn dibujar(ancho: i32, alto: i32, f: impl FnOnce(&mut Lienzo<'_>)) -> Dibujo {
    let (ancho, alto) = (ancho.clamp(1, 256), alto.clamp(1, 256));
    let mut pixeles: Vec<u32> = alloc::vec![0; (ancho * alto) as usize];
    if let Some(mut l) = Lienzo::nuevo(&mut pixeles, ancho as u32, alto as u32, ancho as usize) {
        f(&mut l);
    }
    Dibujo { cuadro: Cuadro { pixeles, ms: 0 }, ancho: ancho as u32, alto: alto as u32 }
}

/// Tres rayas.
pub fn programas(lado: u32, color: u32) -> Dibujo {
    let lado = lado.clamp(14, 128) as i32;
    dibujar(14, lado, |l| {
        for i in -1..=1 {
            l.redondo(Rect::nuevo(0, lado / 2 - 1 + i * 5, 14, 2), 1, color);
        }
    })
}

/// El signo de encendido: un anillo abierto arriba y una raya.
pub fn apagar(lado: u32, color: u32) -> Dibujo {
    let lado = lado.clamp(18, 128) as i32;
    dibujar(18, lado, |l| {
        let (cx, cy) = (9, lado / 2);
        let aro = Rect::nuevo(cx - 7, cy - 6, 14, 14);
        l.marco(aro, 7, 2, color);
        // El hueco de arriba deja ver la barra.
        l.poner(Rect::nuevo(cx - 3, aro.y - 1, 6, 5), 0);
        l.redondo(Rect::nuevo(cx - 1, cy - 8, 2, 8), 1, color);
    })
}

/// Cuatro barras de señal. `colores`: llena, error y apagada.
pub fn wifi(lado: u32, senal: Senal, colores: [u32; 3]) -> Dibujo {
    let lado = lado.clamp(16, 128) as i32;
    let [acento, error, tenue] = colores;
    dibujar(15, lado, |l| {
        let base = lado / 2 + 7;
        let (llenas, color) = match senal {
            Senal::Barras(n) => (i32::from(n), acento),
            Senal::Problema => (4, error),
            _ => (0, tenue),
        };
        for i in 0..4 {
            let alto = (i + 1) * 3 + 2;
            l.redondo(Rect::nuevo(i * 4, base - alto, 3, alto), 1, if i < llenas { color } else { tenue });
        }
        if senal == Senal::SinTarjeta {
            l.redondo(Rect::nuevo(0, lado / 2, 15, 2), 1, error);
        }
    })
}
