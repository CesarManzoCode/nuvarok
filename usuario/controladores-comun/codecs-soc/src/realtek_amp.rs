//! Realtek RT1011 y RT1015: amplificadores por I²C (registros de 16 bits). Su
//! reloj sale de una PLL que toma el reloj de bit del enlace.

use controlador::familias::sonido::{Enlace, FormatoI2s, TipoPunto};
use controlador::{Con, Fallo};

use crate::acceso::Acceso;
use crate::chip::{Admite, DefPunto, Entorno, Escala, i2s, sin_reloj};
use crate::tabla::{BASE, Camino, Identidad, Paso, Tabla, Volumen};

const ADMITE: Admite = Admite { frecuencias: &[44_100, 48_000, 96_000], profundidades: &[16, 24] };
/// Volumen del RT1015: 0,75 dB por paso; 127 es 0 dB.
const VOLUMEN_1015: Escala = Escala { cero: 127, minimo: 0, paso: 75 };

/// Los divisores de una PLL Realtek.
#[derive(Clone, Copy)]
pub(crate) struct Pll {
    /// `None` si el divisor de entrada va anulado.
    pub m: Option<u32>,
    pub n: u32,
    pub k: u32,
}

/// Busca los divisores: la salida es `entrada * (n + 2) / ((m + 2) * (k + 2))`,
/// con `m` anulable y el oscilador (`salida * (k + 2)`) entre 80 y 150 MHz.
pub(crate) fn pll(entrada: u64, salida: u64) -> Option<Pll> {
    if !(256_000..=50_000_000).contains(&entrada) || salida == 0 {
        return None;
    }
    let mut mejor: Option<(u64, Pll)> = None;
    for k in 0..=0x1fu64 {
        let oscilador = salida * (k + 2);
        if !(80_000_000..=150_000_000).contains(&oscilador) {
            continue;
        }
        for m in core::iter::once(None).chain((0..=0xfu64).map(Some)) {
            let divisor = m.map_or(1, |m| m + 2);
            let multiplicador = (oscilador * divisor + entrada / 2) / entrada;
            if !(2..=0x1ff + 2).contains(&multiplicador) {
                continue;
            }
            let obtenida = entrada * multiplicador / (divisor * (k + 2));
            let error = obtenida.abs_diff(salida);
            if mejor.is_none_or(|x| error < x.0) {
                let p = Pll { m: m.map(|m| m as u32), n: (multiplicador - 2) as u32, k: k as u32 };
                mejor = Some((error, p));
            }
        }
    }
    mejor.map(|(_, p)| p)
}

/// Programa la PLL a 256 veces la frecuencia desde el reloj de bit.
fn reloj(a: &Acceso, chip: &str, enlace: &Enlace) -> Result<(), Fallo> {
    let x = i2s(enlace)?;
    let frecuencia = enlace.formato.frecuencia;
    if x.codec_amo {
        return Err(Fallo::no_soportado("un amplificador Realtek dando el reloj del enlace"));
    }
    let p = pll(u64::from(x.reloj_bit_hz), 256 * u64::from(frecuencia)).ok_or_else(|| sin_reloj(chip, x, frecuencia))?;
    let primero = match p.m {
        Some(m) => m << 12 | p.n,
        None => 1 << 11 | p.n,
    };
    a.escribir(0x0a, primero)?;
    a.escribir(0x0c, p.k)
}

/// El código de la forma de la trama.
fn forma(f: FormatoI2s) -> u32 {
    match f {
        FormatoI2s::I2s => 0x0,
        FormatoI2s::JustificadoIzquierda => 0x1,
        FormatoI2s::DspA => 0x2,
        FormatoI2s::DspB => 0x3,
    }
}

fn formato_1015(a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
    let x = i2s(enlace)?;
    reloj(a, "RT1015", enlace)?;
    // La PLL desde el reloj de bit, el sistema desde la PLL y sin predivisor.
    a.cambiar(0x04, 0xe070, 0x2000 | 0x8000)?;
    let largo = match enlace.formato.bits {
        16 => 0x000,
        24 => 0x200,
        _ => return Err(Fallo::no_soportado("esa profundidad en el RT1015")),
    };
    a.cambiar(0x111, 0x4707, largo | forma(x.formato)).con("formato del RT1015")?;
    a.cambiar(0x114, 0x8000, 0)
}

fn formato_1011(a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
    let x = i2s(enlace)?;
    a.cambiar(0x20, 0x8000, 0)?;
    reloj(a, "RT1011", enlace)?;
    a.cambiar(0x04, 0xe070, 0x2000 | 0x8000)?;
    let (datos, ranura) = match (enlace.formato.bits, x.bits_ranura) {
        (16, 16) => (0x000, 0x00),
        (16, 24) => (0x000, 0x22),
        (16, 32) => (0x000, 0x33),
        (24, 24) => (0x240, 0x22),
        (24, 32) => (0x240, 0x33),
        _ => return Err(Fallo::no_soportado("esa profundidad o ranura en el RT1011")),
    };
    a.cambiar(0x111, 0x47e7, datos | forma(x.formato)).con("formato del RT1011")?;
    a.cambiar(0x114, 0x8077, ranura)?;
    a.cambiar(0x11e, 0x8000, 0)
}

pub static RT1015: Tabla = Tabla {
    nombre: "RT1015",
    amplificador: true,
    admite: ADMITE,
    identidad: Some(Identidad { registro: 0x7d, mascara: 0xffff, valores: &[0x1011, 0x1015] }),
    arranque: &[Paso::E(0x00, 0x0000), Paso::Ms(10)],
    formato: Some(formato_1015),
    caminos: &[Camino {
        def: DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 0),
        encender: &[
            Paso::C(0x322, 0x200, 0x200),
            // Con el elevador de tensión de la placa.
            Paso::E(0x1007, 0x05f7),
            Paso::E(0x1009, 0x0b0a),
            Paso::E(0x0f3, 0xacfe),
            Paso::E(0x32d, 0xaa00),
            Paso::E(0x0f3, 0xecfe),
            Paso::C(0x20, 0x8000, 0x8000),
            Paso::C(0x519, 0x1000, 0x1000),
        ],
        apagar: &[
            Paso::E(0x32d, 0xa800),
            Paso::E(0x1007, 0x05f5),
            Paso::E(0x1009, 0x0b9a),
            Paso::C(0x322, 0x200, 0x000),
        ],
        volumen: Some(Volumen {
            campos: &[(0x102, 0xfe00)],
            escala: VOLUMEN_1015,
            mudo: &[Paso::C(0x106, 0x9000, 0x9000)],
            suena: &[Paso::C(0x106, 0x9000, 0x0000)],
            escribir: None,
        }),
    }],
    apagado: &[Paso::C(0x322, 0x200, 0x000)],
    informe: &[("identidad", 0x7d), ("reloj", 0x04)],
    ..BASE
};

pub static RT1011: Tabla = Tabla {
    nombre: "RT1011",
    amplificador: true,
    admite: ADMITE,
    identidad: Some(Identidad { registro: 0x7d, mascara: 0xffff, valores: &[0x1011] }),
    arranque: &[
        Paso::E(0x00, 0x0000),
        Paso::Ms(10),
        Paso::T(&[
            (0x32d, 0xa840), (0x110, 0x0a20), (0x104, 0xa032), (0x519, 0xb00c), (0x51a, 0xcccc),
            (0x313, 0x6054), (0x32b, 0x3e55), (0x32c, 0x0520), (0x330, 0xe188), (0x328, 0x16f2),
            (0x702, 0x0004), (0x22, 0xc313), (0x1500, 0x0707), (0x1204, 0xcb00), (0x102, 0xe702),
            (0x106, 0x2004),
        ]),
    ],
    formato: Some(formato_1011),
    caminos: &[Camino {
        def: DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 0),
        encender: &[
            Paso::C(0x322, 0xe0a0, 0xe0a0),
            Paso::C(0x324, 0x0007, 0x0007),
            Paso::C(0x326, 0x5ff5, 0x5ff5),
            Paso::C(0x328, 0x1600, 0x1600),
            Paso::C(0x316, 0x0004, 0x0004),
            Paso::C(0x106, 0x8000, 0x0000),
            Paso::C(0x50c, 0xc000, 0xc000),
            Paso::C(0x32d, 0x0020, 0x0020),
            Paso::Ms(50),
            Paso::C(0x1300, 0x1000, 0x1000),
        ],
        apagar: &[
            Paso::C(0x32d, 0x0020, 0x0000),
            Paso::C(0x50c, 0xc000, 0x0000),
            Paso::Ms(200),
            Paso::C(0x1300, 0x1000, 0x0000),
            Paso::C(0x106, 0x8000, 0x8000),
            Paso::C(0x316, 0x0004, 0x0000),
            Paso::C(0x328, 0x1600, 0x0000),
            Paso::C(0x326, 0x5ff5, 0x0000),
            Paso::C(0x324, 0x0007, 0x0000),
            Paso::C(0x322, 0xe0a0, 0x0000),
        ],
        volumen: None,
    }],
    apagado: &[],
    informe: &[("identidad", 0x7d), ("reloj", 0x04)],
    ..BASE
};
