//! Los descriptores de 32 bytes: qué textura se lee y cómo.

use controlador::familias::video::cuadro::{Borde, Filtro};
use controlador::familias::video::{FormatoPixel, Superficie};

pub const LARGO: usize = 32;
/// Los muestreadores: los tres bordes con el téxel más cercano y con bilineal.
pub const MUESTREADORES: usize = 6;

type Descriptor = [u32; 8];

fn poner(d: &mut Descriptor, desde: usize, valor: u32) {
    let v = u64::from(valor) << (desde % 32);
    for (n, parte) in [v as u32, (v >> 32) as u32].into_iter().enumerate() {
        if let Some(p) = d.get_mut(desde / 32 + n) {
            *p |= parte;
        }
    }
}

/// El tamaño de los componentes y de dónde sale cada color: la gráfica los
/// nombra del bit más bajo al más alto, y aquí el azul va abajo.
fn formato(f: FormatoPixel) -> (u32, [u32; 4]) {
    const ROJO: u32 = 2;
    const VERDE: u32 = 3;
    const AZUL: u32 = 4;
    const ALFA: u32 = 5;
    const UNO: u32 = 7;
    match f {
        FormatoPixel::Xrgb8888 => (8, [AZUL, VERDE, ROJO, UNO]),
        FormatoPixel::Argb8888 => (8, [AZUL, VERDE, ROJO, ALFA]),
        FormatoPixel::Xrgb2101010 => (9, [AZUL, VERDE, ROJO, UNO]),
    }
}

/// Una superficie lineal ya revisada. `nueva`: el descriptor de Blackwell.
pub fn textura(s: &Superficie, nueva: bool) -> Descriptor {
    let mut d = [0; 8];
    let (medidas, origen) = formato(s.formato);
    let (bajo, alto) = (s.direccion as u32, (s.direccion >> 32) as u32);
    const LINEAL: u32 = 2;
    const DOS_D_SIN_NIVELES: u32 = 7;
    if nueva {
        poner(&mut d, 0, bajo);
        poner(&mut d, 32, alto);
        poner(&mut d, 64, s.paso >> 5);
        // Calidad alta en las tres elecciones de nivel.
        poner(&mut d, 81, 7);
        for (n, o) in origen.into_iter().enumerate() {
            poner(&mut d, 96 + n * 3, o);
        }
        // Componentes normalizados sin signo: 0.
        poner(&mut d, 112, medidas);
        poner(&mut d, 124, LINEAL);
        poner(&mut d, 128, s.ancho - 1);
        poner(&mut d, 145, 1);
        poner(&mut d, 150, DOS_D_SIN_NIVELES);
        poner(&mut d, 156, 1);
        poner(&mut d, 160, s.alto - 1);
    } else {
        poner(&mut d, 0, medidas);
        const NORMALIZADO: u32 = 2;
        for (n, o) in origen.into_iter().enumerate() {
            poner(&mut d, 7 + n * 3, NORMALIZADO);
            poner(&mut d, 19 + n * 3, o);
        }
        poner(&mut d, 32, bajo);
        poner(&mut d, 64, alto);
        poner(&mut d, 85, LINEAL);
        poner(&mut d, 96, s.paso >> 5);
        poner(&mut d, 112, 7);
        poner(&mut d, 128, s.ancho - 1);
        poner(&mut d, 151, DOS_D_SIN_NIVELES);
        // El borde sale del muestreador.
        poner(&mut d, 157, 7);
        poner(&mut d, 160, s.alto - 1);
        poner(&mut d, 191, 1);
    }
    // Cómo se reparten las lecturas anisotrópicas, que aquí no se piden.
    poner(&mut d, 215, 2);
    poner(&mut d, 217, 1);
    d
}

pub fn lugar(f: Filtro, b: Borde) -> u32 {
    let filtro = match f {
        Filtro::Vecino => 0,
        Filtro::Bilineal => 3,
    };
    filtro
        + match b {
            Borde::Repetir => 0,
            Borde::Espejo => 1,
            Borde::Estirar => 2,
        }
}

/// El muestreador del lugar `n`.
pub fn muestreador(n: u32) -> Descriptor {
    let (borde, filtro) = (n % 3, if n >= 3 { 2 } else { 1 });
    let mut d = [0; 8];
    // El borde en las tres direcciones; lo demás, como lo deja Mesa.
    d[0] = borde | borde << 3 | borde << 6 | 1 << 13 | 1 << 14 | 1 << 17;
    // Cerca, lejos, sin niveles.
    d[1] = filtro | filtro << 4 | 1 << 6 | 2 << 8;
    d
}
