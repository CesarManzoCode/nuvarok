//! Realtek RT5640 por I²C (registros de 8 bits con valores de 16): auriculares,
//! altavoz y micrófono. Su reloj sale de la PLL1, que toma el reloj de bit.

use controlador::familias::sonido::{Enlace, FormatoI2s, TipoPunto};
use controlador::{Con, Fallo};

use crate::acceso::Acceso;
use crate::chip::{Admite, DefPunto, Entorno, Escala, i2s, sin_reloj};
use crate::realtek_amp::pll;
use crate::tabla::{BASE, Camino, Paso, Tabla, Volumen, correr};

const ADMITE: Admite = Admite { frecuencias: &[44_100, 48_000, 96_000], profundidades: &[16, 24] };
/// Auriculares y altavoz: atenuación de 1,5 dB por paso; 8 es 0 dB.
const SALIDA: Escala = Escala { cero: 8, minimo: 39, paso: -150 };

/// Identifica, reinicia y enciende la polarización.
fn arranque(a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
    if a.leer(0xff).con("leer la identidad del RT5640")? != 0x6231 {
        return Err(Fallo::no_soportado("no es un RT5640"));
    }
    correr(a, &[
        Paso::E(0x00, 0x0000),
        // Registros privados: índice en 0x6a y dato en 0x6c.
        Paso::E(0x6a, 0x3d),
        Paso::E(0x6c, 0x3600),
        Paso::E(0x6a, 0x12),
        Paso::E(0x6c, 0x0aa8),
        Paso::E(0x6a, 0x14),
        Paso::E(0x6c, 0x0aaa),
        Paso::E(0x6a, 0x21),
        Paso::E(0x6c, 0xe0e0),
        Paso::E(0x6a, 0x23),
        Paso::E(0x6c, 0x1804),
        Paso::C(0xfa, 0x0800, 0x0800),
        // Referencias y polarización.
        Paso::C(0x63, 0xa810, 0xa810),
        Paso::Ms(10),
        Paso::C(0x63, 0x4008, 0x4008),
        Paso::C(0xfa, 0x0301, 0x0301),
        Paso::C(0x93, 0x0030, 0x0030),
        Paso::C(0x2e, 0xfc00, 0x0c00),
    ])
    .con("arranque del RT5640")
}

fn formato(a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
    let x = i2s(enlace)?;
    let frecuencia = enlace.formato.frecuencia;
    if x.codec_amo {
        return Err(Fallo::no_soportado("el RT5640 dando el reloj del enlace"));
    }
    let p = pll(u64::from(x.reloj_bit_hz), 512 * u64::from(frecuencia)).ok_or_else(|| sin_reloj("RT5640", x, frecuencia))?;
    let (m, anulado) = match p.m {
        Some(m) => (m, 0),
        None => (0, 1),
    };
    a.cambiar(0x80, 0x3000, 0x1000)?;
    a.escribir(0x81, p.n << 7 | p.k)?;
    a.escribir(0x82, m << 12 | anulado << 11)?;
    a.cambiar(0x64, 0x0200, 0x0200)?;
    a.cambiar(0x80, 0xc000, 0x4000)?;
    let forma = match x.formato {
        FormatoI2s::I2s => 0x0,
        FormatoI2s::JustificadoIzquierda => 0x1,
        FormatoI2s::DspA => 0x2,
        FormatoI2s::DspB => 0x3,
    };
    let largo = match enlace.formato.bits {
        16 => 0x0,
        24 => 0x8,
        _ => return Err(Fallo::no_soportado("esa profundidad en el RT5640")),
    };
    a.cambiar(0x70, 0x808f, 0x8000 | largo | forma).con("formato del RT5640")?;
    // El reloj del sistema partido por dos queda en 256 veces la frecuencia.
    a.cambiar(0x73, 0x7000, 0x1000)
}

pub static RT5640: Tabla = Tabla {
    nombre: "RT5640",
    admite: ADMITE,
    carga: Some(arranque),
    formato: Some(formato),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 0),
            encender: &[
                Paso::C(0x61, 0x9800, 0x9800),
                Paso::C(0x63, 0x0004, 0x0004),
                Paso::C(0x29, 0x4040, 0x0000),
                Paso::C(0x2a, 0x4040, 0x0000),
                Paso::C(0x63, 0x00c0, 0x00c0),
                Paso::C(0x45, 0x4000, 0x0000),
                // Encendido sin chasquido del amplificador de auriculares.
                Paso::E(0x6a, 0x24),
                Paso::C(0x6c, 0x0700, 0x0200),
                Paso::C(0x8f, 0x2000, 0x2000),
                Paso::C(0x8e, 0x000d, 0x0009),
                Paso::E(0x6a, 0x77),
                Paso::E(0x6c, 0x9f00),
                Paso::C(0x63, 0x4008, 0x0000),
                Paso::C(0x63, 0x0020, 0x0020),
                Paso::Ms(10),
                Paso::C(0x63, 0x4008, 0x4008),
                Paso::C(0x8f, 0x2040, 0x0040),
                Paso::C(0x91, 0x0300, 0x0200),
                Paso::C(0x90, 0x0777, 0x0737),
                Paso::E(0x6a, 0x37),
                Paso::E(0x6c, 0x1c00),
                Paso::C(0x8e, 0x000c, 0x0004),
                Paso::E(0x6a, 0x24),
                Paso::C(0x6c, 0x0700, 0x0400),
            ],
            apagar: &[
                Paso::C(0x02, 0x8080, 0x8080),
                Paso::Ms(70),
                Paso::C(0x45, 0x4000, 0x4000),
                Paso::C(0x63, 0x00e0, 0x0000),
            ],
            volumen: Some(Volumen {
                campos: &[(0x02, 0x3f00), (0x02, 0x003f)],
                escala: SALIDA,
                mudo: &[Paso::C(0x02, 0x8080, 0x8080)],
                suena: &[Paso::C(0x02, 0x8080, 0x0000)],
                escribir: None,
            }),
        },
        Camino {
            def: DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 0),
            encender: &[
                Paso::C(0x61, 0x9801, 0x9801),
                Paso::C(0x63, 0x0004, 0x0004),
                Paso::C(0x29, 0x4040, 0x0000),
                Paso::C(0x2a, 0x4040, 0x0000),
                Paso::C(0x65, 0x3000, 0x3000),
                Paso::C(0x66, 0xc000, 0xc000),
                Paso::C(0x46, 0x0008, 0x0000),
                Paso::C(0x47, 0x0008, 0x0000),
                Paso::C(0x48, 0x1000, 0x0000),
                Paso::C(0x49, 0x1000, 0x0000),
            ],
            apagar: &[
                Paso::C(0x01, 0x8080, 0x8080),
                Paso::C(0x61, 0x0001, 0x0000),
                Paso::C(0x66, 0xc000, 0x0000),
                Paso::C(0x65, 0x3000, 0x0000),
            ],
            volumen: Some(Volumen {
                campos: &[(0x01, 0x3f00), (0x01, 0x003f)],
                escala: SALIDA,
                mudo: &[Paso::C(0x01, 0x8080, 0x8080)],
                suena: &[Paso::C(0x01, 0x8080, 0x0000)],
                escribir: None,
            }),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono (entrada 2)", 2, 0),
            encender: &[
                Paso::C(0x61, 0x8006, 0x8006),
                Paso::C(0x62, 0x8000, 0x8000),
                Paso::C(0x64, 0x1800, 0x1800),
                Paso::C(0x65, 0x0c00, 0x0c00),
                Paso::C(0x3c, 0x0010, 0x0000),
                Paso::C(0x3e, 0x0010, 0x0000),
                Paso::C(0x27, 0x4040, 0x0000),
            ],
            apagar: &[
                Paso::C(0x27, 0x4040, 0x4040),
                Paso::C(0x61, 0x0006, 0x0000),
                Paso::C(0x65, 0x0c00, 0x0000),
            ],
            volumen: None,
        },
    ],
    apagado: &[Paso::E(0x8e, 0x0004), Paso::E(0x8f, 0x1100), Paso::C(0xfa, 0x0001, 0x0000)],
    informe: &[("identidad", 0xff)],
    ..BASE
};
