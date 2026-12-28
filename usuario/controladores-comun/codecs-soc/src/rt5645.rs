//! Realtek RT5645 y RT5650 por I²C (registros de 8 bits con valores de 16):
//! auriculares, altavoz y micrófono. Su reloj sale de la PLL1, que toma el
//! reloj de bit. Se diferencian en el arranque y en cómo encienden los
//! auriculares.

use controlador::familias::sonido::{Enlace, FormatoI2s, TipoPunto};
use controlador::{Con, Fallo};

use crate::acceso::Acceso;
use crate::chip::{Admite, DefPunto, Entorno, Escala, i2s, sin_reloj};
use crate::realtek_amp::pll;
use crate::tabla::{BASE, Camino, Paso, Tabla, Volumen, correr};

const ADMITE: Admite = Admite { frecuencias: &[44_100, 48_000, 96_000], profundidades: &[16, 24] };
/// Auriculares y altavoz: atenuación de 1,5 dB por paso; 8 es 0 dB.
const SALIDA: Escala = Escala { cero: 8, minimo: 39, paso: -150 };

/// Lo común del arranque: ajustes privados (índice en 0x6a, dato en 0x6c),
/// referencias y polarización.
const COMUN: &[Paso] = &[
    Paso::E(0x29, 0x8080),
    Paso::E(0x6a, 0x3d),
    Paso::E(0x6c, 0x3600),
    Paso::E(0x6a, 0x1c),
    Paso::E(0x6c, 0xfd70),
    Paso::E(0x6a, 0x20),
    Paso::E(0x6c, 0x611f),
    Paso::E(0x6a, 0x21),
    Paso::E(0x6c, 0x4040),
    Paso::E(0x6a, 0x23),
    Paso::E(0x6c, 0x0004),
    Paso::E(0x8a, 0x0120),
    Paso::C(0xa0, 0x00c0, 0x00c0),
    Paso::C(0x63, 0xa810, 0xa810),
    Paso::Ms(10),
    Paso::C(0x63, 0x4008, 0x4008),
    Paso::C(0xfa, 0x0001, 0x0001),
    Paso::E(0x8f, 0x1140),
];

fn identidad(a: &Acceso, esperada: u32, nombre: &str) -> Result<(), Fallo> {
    a.escribir(0x00, 0).con("reiniciar el códec")?;
    let leida = a.leer(0xff).con("leer la identidad")?;
    if leida != esperada {
        return Err(Fallo::no_soportado(nombre));
    }
    Ok(())
}

fn arranque_5645(a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
    identidad(a, 0x6308, "no es un RT5645")?;
    correr(a, COMUN).con("arranque del RT5645")
}

fn arranque_5650(a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
    identidad(a, 0x6419, "no es un RT5650")?;
    correr(a, COMUN).con("arranque del RT5650")?;
    correr(a, &[
        Paso::E(0xf6, 0x0100),
        Paso::E(0x63, 0x0002),
        Paso::E(0xdd, 0x6728),
        Paso::E(0x6a, 0x3a),
        Paso::E(0x6c, 0x0000),
        Paso::E(0xa1, 0x4059),
        Paso::E(0xfc, 0x0200),
        // La lista anterior pisa la polarización.
        Paso::C(0x63, 0xa810, 0xa810),
        Paso::Ms(10),
        Paso::C(0x63, 0x4008, 0x4008),
    ])
    .con("ajustes del RT5650")
}

fn formato(a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
    let x = i2s(enlace)?;
    let frecuencia = enlace.formato.frecuencia;
    if x.codec_amo {
        return Err(Fallo::no_soportado("el códec dando el reloj del enlace"));
    }
    let p = pll(u64::from(x.reloj_bit_hz), 512 * u64::from(frecuencia)).ok_or_else(|| sin_reloj("RT5645", x, frecuencia))?;
    let (m, anulado) = match p.m {
        Some(m) => (m, 0),
        None => (0, 1),
    };
    a.cambiar(0x80, 0x3800, 0x0800)?;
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
        _ => return Err(Fallo::no_soportado("esa profundidad en el códec")),
    };
    a.cambiar(0x70, 0x808f, 0x8000 | largo | forma).con("formato del códec")?;
    a.cambiar(0x73, 0x7000, 0x1000)
}

/// El encendido digital que precede a los auriculares.
macro_rules! auriculares {
    ($($paso:expr),* $(,)?) => {
        &[
            Paso::C(0x61, 0x9800, 0x9800),
            Paso::C(0x62, 0x0800, 0x0800),
            Paso::C(0x65, 0x0002, 0x0002),
            Paso::C(0x83, 0x0800, 0x0800),
            Paso::C(0x29, 0x4040, 0x0000),
            Paso::C(0x2a, 0x4040, 0x0000),
            Paso::C(0x45, 0x4000, 0x0000),
            Paso::C(0x64, 0x0004, 0x0004),
            Paso::C(0x66, 0x0020, 0x0020),
            $($paso,)*
        ]
    };
}

const fn volumen_de(campos: &'static [(u32, u32)], mudo: &'static [Paso], suena: &'static [Paso]) -> Option<Volumen> {
    Some(Volumen { campos, escala: SALIDA, mudo, suena, escribir: None })
}

const VOLUMEN_HP: Option<Volumen> = volumen_de(
    &[(0x02, 0x3f00), (0x02, 0x003f)],
    &[Paso::C(0x02, 0x8080, 0x8080)],
    &[Paso::C(0x02, 0x8080, 0x0000)],
);

const ALTAVOZ: Camino = Camino {
    def: DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 0),
    encender: &[
        Paso::C(0x61, 0x9800, 0x9800),
        Paso::C(0x62, 0x0800, 0x0800),
        Paso::C(0x65, 0x3002, 0x3002),
        Paso::C(0x66, 0xc000, 0xc000),
        Paso::C(0x29, 0x4040, 0x0000),
        Paso::C(0x2a, 0x4040, 0x0000),
        Paso::C(0x46, 0x0002, 0x0000),
        Paso::C(0x47, 0x0002, 0x0000),
        Paso::C(0x48, 0x2001, 0x0000),
        Paso::C(0x61, 0x0301, 0x0301),
    ],
    apagar: &[
        Paso::C(0x01, 0x8080, 0x8080),
        Paso::E(0xb1, 0x0000),
        Paso::C(0x61, 0x0301, 0x0000),
        Paso::C(0x66, 0xc000, 0x0000),
        Paso::C(0x65, 0x3000, 0x0000),
    ],
    volumen: volumen_de(
        &[(0x01, 0x3f00), (0x01, 0x003f)],
        &[Paso::C(0x01, 0x8080, 0x8080)],
        &[Paso::C(0x01, 0x8080, 0x0000)],
    ),
};

const MICROFONO: Camino = Camino {
    def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono (entrada 2)", 2, 0),
    encender: &[
        Paso::C(0x61, 0x8006, 0x8006),
        Paso::C(0x62, 0x8000, 0x8000),
        Paso::C(0x64, 0x4820, 0x4820),
        Paso::C(0x65, 0x0c00, 0x0c00),
        Paso::C(0x3c, 0x0004, 0x0000),
        Paso::C(0x3e, 0x0004, 0x0000),
        Paso::C(0x27, 0x4040, 0x0000),
    ],
    apagar: &[
        Paso::C(0x27, 0x4040, 0x4040),
        Paso::C(0x61, 0x0006, 0x0000),
        Paso::C(0x64, 0x0020, 0x0000),
        Paso::C(0x65, 0x0c00, 0x0000),
    ],
    volumen: None,
};

pub static RT5645: Tabla = Tabla {
    nombre: "RT5645",
    admite: ADMITE,
    carga: Some(arranque_5645),
    formato: Some(formato),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 0),
            encender: auriculares![
                Paso::C(0x8f, 0x2000, 0x2000),
                Paso::E(0x8e, 0x000d),
                Paso::E(0x6a, 0x77),
                Paso::E(0x6c, 0x9f01),
                Paso::Ms(150),
                Paso::C(0x63, 0x4008, 0x0000),
                Paso::C(0x66, 0x0c00, 0x0c00),
                Paso::C(0x63, 0x00e0, 0x00e0),
                Paso::Ms(5),
                Paso::C(0x63, 0x4008, 0x4008),
                Paso::C(0x8e, 0x0014, 0x0014),
                Paso::E(0x6a, 0x14),
                Paso::E(0x6c, 0x1aaa),
                Paso::E(0x6a, 0x24),
                Paso::E(0x6c, 0x0430),
                // Salida sin chasquido.
                Paso::C(0x90, 0x0777, 0x0737),
                Paso::E(0x6a, 0x37),
                Paso::E(0x6c, 0xfc00),
                Paso::C(0x8e, 0x8000, 0x8000),
                Paso::C(0x8e, 0x0040, 0x0040),
                Paso::C(0x8e, 0x0340, 0x0300),
                Paso::Ms(40),
                Paso::C(0x8e, 0x0304, 0x0000),
            ],
            apagar: &[
                Paso::C(0x02, 0x8080, 0x8080),
                Paso::E(0x8e, 0x0000),
                Paso::C(0x63, 0x00e0, 0x0000),
                Paso::C(0x8f, 0x2000, 0x0000),
                Paso::C(0x45, 0x4000, 0x4000),
            ],
            volumen: VOLUMEN_HP,
        },
        ALTAVOZ,
        MICROFONO,
    ],
    informe: &[("identidad", 0xff)],
    ..BASE
};

pub static RT5650: Tabla = Tabla {
    nombre: "RT5650",
    admite: ADMITE,
    carga: Some(arranque_5650),
    formato: Some(formato),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 0),
            encender: auriculares![
                Paso::E(0x8f, 0x3100),
                Paso::E(0x91, 0x0e06),
                Paso::E(0x8e, 0x000d),
                Paso::E(0x6a, 0x77),
                Paso::E(0x6c, 0x9f01),
                Paso::Ms(20),
                Paso::C(0x8e, 0x0010, 0x0010),
                Paso::E(0x6a, 0x3e),
                Paso::E(0x6c, 0x7400),
                Paso::E(0x90, 0x0737),
                Paso::E(0x6a, 0x37),
                Paso::E(0x6c, 0xfc00),
                Paso::E(0x8f, 0x1140),
                Paso::C(0x63, 0x00c0, 0x00c0),
                Paso::Ms(90),
                Paso::C(0x8e, 0x8000, 0x8000),
                Paso::C(0x8e, 0x0040, 0x0040),
                Paso::C(0x8e, 0x0340, 0x0300),
                Paso::Ms(40),
                Paso::C(0x8e, 0x0304, 0x0000),
            ],
            apagar: &[
                Paso::C(0x02, 0x8080, 0x8080),
                Paso::E(0x6a, 0x3e),
                Paso::E(0x6c, 0x7400),
                Paso::E(0x90, 0x0737),
                Paso::E(0x8f, 0x1140),
                Paso::Ms(100),
                Paso::E(0x8e, 0x0001),
                Paso::C(0x63, 0x00c0, 0x0000),
                Paso::C(0x45, 0x4000, 0x4000),
            ],
            volumen: VOLUMEN_HP,
        },
        ALTAVOZ,
        MICROFONO,
    ],
    informe: &[("identidad", 0xff)],
    ..BASE
};
