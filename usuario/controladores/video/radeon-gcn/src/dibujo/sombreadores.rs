//! Los sombreadores incluidos y lo que el motor tiene que saber de uno propio.
//!
//! Contrato de todo sombreador, incluido o propio: `s[0:1]` trae la dirección de
//! la tabla del dibujo (ver `cuadro`). El de vértices recibe el número de
//! vértice en `v0`; el de píxeles, la máscara de primitiva en `s2` (va a `m0`) y,
//! desde `v0`, las entradas que haya pedido. El color sale por `mrt0`
//! comprimido, en 16 bits de coma flotante.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::video::cuadro::Programa;
use controlador::{Causa, Fallo};

use super::codigo::{gcn1, gcn3};
use crate::chip::Familia;

/// Coordenadas baricéntricas en el centro del píxel, con perspectiva.
const ENTRADA_CENTRO: u32 = 1 << 1;
/// Las entradas con pesos de interpolación: al menos una tiene que estar, o el
/// motor se cuelga.
const ENTRADAS_CON_PESO: u32 = 0x7f;
const ENTRADAS_VALIDAS: u32 = 0xffff;
/// `POS_W` sale de los pesos con perspectiva.
const ENTRADA_W: u32 = 1 << 11;
const PESOS_PERSPECTIVA: u32 = 0xf;
const PARAMETROS_MAXIMOS: u8 = 32;
const ESCALARES_MAXIMOS: u8 = 96;

/// Registros que el motor reserva detrás de los que usa el programa: VCC, la
/// memoria privada y la máscara de repetición de accesos.
const ESCALARES_RESERVADOS: u32 = 6;
/// Desnormales de 16 y 64 bits, redondeo al más cercano.
const MODO_FLOTANTE: u32 = 0xc0 << 12;
const LIMITAR_A_UNO: u32 = 1 << 21;

fn argumento(que: impl Into<alloc::string::String>) -> Fallo {
    Fallo::nuevo(Causa::Argumento, que)
}

/// Que el motor lo pueda arrancar sin colgarse.
pub fn comprobar(p: &Programa, de_pixeles: bool) -> Result<(), Fallo> {
    let falla = |que: &str| Err(argumento(format!("dibujo: sombreador {p:x?}: {que}")));
    if p.direccion == 0 || p.direccion % 256 != 0 || p.direccion >> 40 != 0 {
        return falla("el código empieza en una dirección de 40 bits múltiplo de 256");
    }
    if p.largo == 0 || p.largo % 4 != 0 {
        return falla("el código mide un número entero de palabras");
    }
    if p.escalares > ESCALARES_MAXIMOS || p.vectoriales == 0 || p.vectoriales > 256 {
        return falla("usa hasta 96 registros escalares y de 1 a 256 vectoriales");
    }
    if p.parametros > PARAMETROS_MAXIMOS {
        return falla("pasa de 32 parámetros");
    }
    if !de_pixeles {
        if p.entradas != 0 || p.descarta {
            return falla("el de vértices no pide entradas de píxel ni descarta");
        }
        // El motor cuelga si espera un parámetro que nadie exporta.
        return if p.parametros == 0 { falla("el de vértices exporta al menos un parámetro") } else { Ok(()) };
    }
    if p.entradas & !ENTRADAS_VALIDAS != 0 || p.entradas & ENTRADAS_CON_PESO == 0 {
        return falla("el de píxeles pide al menos una entrada con pesos de interpolación");
    }
    if p.entradas & ENTRADA_W != 0 && p.entradas & PESOS_PERSPECTIVA == 0 {
        return falla("la posición w exige una entrada con perspectiva");
    }
    Ok(())
}

/// La primera palabra de recursos: registros (vectoriales de 4 en 4, escalares
/// de 8 en 8) y modo de coma flotante.
pub fn recursos1(p: &Programa) -> u32 {
    let v = u32::from(p.vectoriales).max(1).saturating_add(3) / 4 - 1;
    let s = (u32::from(p.escalares) + ESCALARES_RESERVADOS).saturating_add(7) / 8 - 1;
    v | s << 6 | MODO_FLOTANTE | LIMITAR_A_UNO
}

/// Los programas incluidos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Incluido {
    Vertices,
    Color,
    Textura,
    TexturaAlfa,
}

/// Uno cada 256 bytes. Lo que sobra lleva `s_nop`, porque el motor lee
/// instrucciones por adelantado.
const PASO: usize = 256;
pub const LARGO_INCLUIDOS: usize = 4096;
const NO_HACER_NADA: u32 = 0xbf80_0000;

impl Incluido {
    const TODOS: [Incluido; 4] = [Incluido::Vertices, Incluido::Color, Incluido::Textura, Incluido::TexturaAlfa];

    fn codigo(self, familia: Familia) -> &'static [u32] {
        if familia == Familia::Vi {
            match self {
                Incluido::Vertices => &gcn3::VERTICES,
                Incluido::Color => &gcn3::COLOR,
                Incluido::Textura => &gcn3::TEXTURA,
                Incluido::TexturaAlfa => &gcn3::TEXTURA_ALFA,
            }
        } else {
            match self {
                Incluido::Vertices => &gcn1::VERTICES,
                Incluido::Color => &gcn1::COLOR,
                Incluido::Textura => &gcn1::TEXTURA,
                Incluido::TexturaAlfa => &gcn1::TEXTURA_ALFA,
            }
        }
    }

    /// Descripción del programa con la memoria de los incluidos en `base`.
    pub fn programa(self, familia: Familia, base: u64) -> Programa {
        let (escalares, vectoriales, parametros, entradas) = match self {
            Incluido::Vertices => (24, 18, 2, 0),
            Incluido::Color => (8, 6, 1, ENTRADA_CENTRO),
            Incluido::Textura | Incluido::TexturaAlfa => (20, 12, 2, ENTRADA_CENTRO),
        };
        Programa {
            direccion: base + (self as usize * PASO) as u64,
            largo: (self.codigo(familia).len() * 4) as u32,
            escalares,
            vectoriales,
            parametros,
            entradas,
            descarta: false,
        }
    }
}

/// La página de los incluidos, tal como va en memoria.
pub fn pagina(familia: Familia) -> Vec<u32> {
    let mut v = vec![NO_HACER_NADA; LARGO_INCLUIDOS / 4];
    for p in Incluido::TODOS {
        for (destino, &palabra) in v.iter_mut().skip(p as usize * PASO / 4).zip(p.codigo(familia)) {
            *destino = palabra;
        }
    }
    v
}
