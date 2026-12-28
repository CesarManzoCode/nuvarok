//! Wolfson/Cirrus WM8960: códec por I²C de registros de 7 bits con valores de 9,
//! que no se leen (se lleva su copia). Necesita reloj maestro.

use controlador::familias::sonido::{Enlace, FormatoI2s, TipoPunto};
use controlador::{Con, Fallo};

use crate::acceso::Acceso;
use crate::chip::{Admite, DefPunto, Entorno, Escala, i2s, sin_reloj};
use crate::tabla::{BASE, Camino, Paso, Tabla, Volumen, correr};

/// Los valores que deja el reinicio.
pub const REINICIO: &[(u32, u32)] = &[
    (0x00, 0x00a7), (0x01, 0x00a7), (0x02, 0x0000), (0x03, 0x0000), (0x04, 0x0000), (0x05, 0x0008),
    (0x06, 0x0000), (0x07, 0x000a), (0x08, 0x01c0), (0x09, 0x0000), (0x0a, 0x00ff), (0x0b, 0x00ff),
    (0x10, 0x0000), (0x11, 0x007b), (0x12, 0x0100), (0x13, 0x0032), (0x14, 0x0000), (0x15, 0x00c3),
    (0x16, 0x00c3), (0x17, 0x01c0), (0x18, 0x0000), (0x19, 0x0000), (0x1a, 0x0000), (0x1b, 0x0000),
    (0x1c, 0x0000), (0x1d, 0x0000), (0x20, 0x0100), (0x21, 0x0100), (0x22, 0x0050), (0x25, 0x0050),
    (0x26, 0x0000), (0x27, 0x0000), (0x28, 0x0000), (0x29, 0x0000), (0x2a, 0x0040), (0x2b, 0x0000),
    (0x2c, 0x0000), (0x2d, 0x0050), (0x2e, 0x0050), (0x2f, 0x0000), (0x30, 0x0002), (0x31, 0x0037),
    (0x33, 0x0080), (0x34, 0x0008), (0x35, 0x0031), (0x36, 0x0026), (0x37, 0x00e9),
];

const ADMITE: Admite = Admite { frecuencias: &[44_100, 48_000], profundidades: &[16, 24] };
/// Auriculares y altavoz: 1 dB por paso, 0x79 es 0 dB.
const SALIDA: Escala = Escala { cero: 0x79, minimo: 0x30, paso: 100 };
/// Divisores del reloj del sistema a la frecuencia, en el orden de sus códigos.
const DIVISORES: [u64; 7] = [256, 384, 512, 768, 1024, 1408, 1536];

/// Reinicio y polarización con las rampas que evitan el chasquido.
fn arranque(a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
    a.escribir(0x0f, 0).con("reiniciar el WM8960")?;
    a.copia_de_reinicio(REINICIO);
    correr(a, &[
        Paso::C(0x18, 0x04, 0x04),
        // Los bits de actualización de los volúmenes.
        Paso::C(0x00, 0x100, 0x100),
        Paso::C(0x01, 0x100, 0x100),
        Paso::C(0x15, 0x100, 0x100),
        Paso::C(0x16, 0x100, 0x100),
        Paso::C(0x0a, 0x100, 0x100),
        Paso::C(0x0b, 0x100, 0x100),
        Paso::C(0x02, 0x100, 0x100),
        Paso::C(0x03, 0x100, 0x100),
        Paso::C(0x28, 0x100, 0x100),
        Paso::C(0x29, 0x100, 0x100),
        Paso::E(0x1c, 0x9c),
        Paso::C(0x19, 0x80, 0x80),
        Paso::Ms(100),
        Paso::C(0x19, 0x40, 0x40),
        Paso::E(0x1c, 0x08),
        Paso::C(0x19, 0x180, 0x80),
    ])
    .con("arranque del WM8960")
}

fn formato(a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
    let x = i2s(enlace)?;
    let frecuencia = enlace.formato.frecuencia;
    if x.codec_amo {
        return Err(Fallo::no_soportado("el WM8960 dando el reloj del enlace"));
    }
    // El reloj maestro, entero o partido por dos, tiene que ser un múltiplo
    // admitido de la frecuencia (sin la PLL).
    let maestro = u64::from(x.reloj_maestro_hz);
    let mut reloj = None;
    for (previo, codigo) in [(1u64, 0u32), (2, 0b100)] {
        if let Some(j) = DIVISORES.iter().position(|&d| d * u64::from(frecuencia) * previo == maestro) {
            reloj = Some((codigo, j as u32));
            break;
        }
    }
    let (previo, divisor) = reloj.ok_or_else(|| sin_reloj("WM8960", x, frecuencia))?;
    a.escribir(0x04, previo | divisor << 3 | divisor << 6)?;
    let forma = match x.formato {
        FormatoI2s::I2s => 0x02,
        FormatoI2s::JustificadoIzquierda => 0x01,
        FormatoI2s::DspA => 0x03,
        FormatoI2s::DspB => 0x13,
    };
    let largo = match enlace.formato.bits {
        16 => 0x0,
        24 => 0x8,
        _ => return Err(Fallo::no_soportado("esa profundidad en el WM8960")),
    };
    a.escribir(0x07, forma | largo)
}

/// Lo que comparten las dos salidas: los DAC, sus mezcladores y sin silencio.
macro_rules! con_dac {
    ($($paso:expr),*) => {
        &[
            Paso::C(0x1a, 0x180, 0x180),
            Paso::C(0x2f, 0x0c, 0x0c),
            Paso::C(0x22, 0x100, 0x100),
            Paso::C(0x25, 0x100, 0x100),
            $($paso,)*
            Paso::C(0x05, 0x08, 0x00),
        ]
    };
}

pub static WM8960: Tabla = Tabla {
    nombre: "WM8960",
    admite: ADMITE,
    carga: Some(arranque),
    formato: Some(formato),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 0),
            encender: con_dac!(Paso::C(0x1a, 0x60, 0x60)),
            apagar: &[Paso::C(0x1a, 0x60, 0x00)],
            volumen: Some(Volumen {
                campos: &[(0x02, 0x7f), (0x03, 0x7f)],
                escala: SALIDA,
                mudo: &[Paso::C(0x02, 0x7f, 0x00), Paso::C(0x03, 0x7f, 0x00)],
                suena: &[],
                escribir: None,
            }),
        },
        Camino {
            def: DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 0),
            encender: con_dac!(Paso::C(0x1a, 0x18, 0x18), Paso::C(0x31, 0xc0, 0xc0)),
            apagar: &[Paso::C(0x31, 0xc0, 0x00), Paso::C(0x1a, 0x18, 0x00)],
            volumen: Some(Volumen {
                campos: &[(0x28, 0x7f), (0x29, 0x7f)],
                escala: SALIDA,
                mudo: &[Paso::C(0x28, 0x7f, 0x00), Paso::C(0x29, 0x7f, 0x00)],
                suena: &[],
                escribir: None,
            }),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono", 2, 0),
            encender: &[
                Paso::C(0x19, 0x3e, 0x3e),
                Paso::C(0x2f, 0x30, 0x30),
                Paso::C(0x20, 0x108, 0x108),
                Paso::C(0x21, 0x108, 0x108),
                Paso::C(0x00, 0x80, 0x00),
                Paso::C(0x01, 0x80, 0x00),
            ],
            apagar: &[
                Paso::C(0x00, 0x80, 0x80),
                Paso::C(0x01, 0x80, 0x80),
                Paso::C(0x2f, 0x30, 0x00),
                Paso::C(0x19, 0x3e, 0x00),
            ],
            volumen: None,
        },
    ],
    apagado: &[Paso::E(0x1c, 0x9c), Paso::E(0x19, 0x00)],
    ..BASE
};
