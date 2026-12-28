//! Realtek RT5682 (registros de 16 bits), por I²C o por SoundWire:
//! auriculares y micrófono de la diadema. Por I²S su reloj sale de la PLL1, que
//! toma el reloj de bit del enlace; por SoundWire, de la PLL2, que toma el del
//! bus.

use controlador::familias::sonido::{Enlace, EnlaceDigital, FormatoI2s, TipoPunto};
use controlador::{Con, Fallo};

use crate::acceso::Acceso;
use crate::chip::{Admite, Clavija, DefPunto, Entorno, Escala, i2s, sin_reloj};
use crate::realtek_amp::pll;
use crate::tabla::{BASE, Camino, Paso, Tabla, Volumen, correr};

const ADMITE: Admite = Admite { frecuencias: &[44_100, 48_000, 96_000], profundidades: &[16, 24] };
/// Volumen de los DAC: 0,75 dB por paso; 87 es 0 dB.
const VOLUMEN: Escala = Escala { cero: 87, minimo: 0, paso: 75 };

fn arranque(a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
    // Activa el modo I²C.
    a.escribir(0xffff, 0x0001).con("poner el RT5682 en modo I²C")?;
    correr(a, &[Paso::Ms(10)])?;
    preparar(a, e, true)
}

fn arranque_sdw(a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
    preparar(a, e, false)?;
    // La PLL2 sobre el reloj del bus y la detección de clavija.
    correr(a, &[
        Paso::T(&[
            (0x156, 0xa266), (0x9b, 0x1700), (0x9c, 0x0006), (0x9d, 0x2600), (0x9e, 0x0c8f),
            (0x84, 0x3000), (0x85, 0x4000),
        ]),
        Paso::C(0x80, 0xec00, 0x4800),
        Paso::C(0x9f, 0xd000, 0xd000),
        Paso::C(0x64, 0x0008, 0x0008),
        Paso::C(0xb7, 0x8400, 0x8400),
    ])
    .con("reloj SoundWire del RT5682")
}

/// Identifica, calibra los auriculares y deja los ajustes de fábrica.
fn preparar(a: &Acceso, e: &mut Entorno, i2c: bool) -> Result<(), Fallo> {
    // Al aparecer en el bus tarda un poco en contestar.
    let mut identidad = 0;
    for _ in 0..10 {
        identidad = a.leer(0xff).con("leer la identidad del RT5682")?;
        if identidad == 0x6530 {
            break;
        }
        correr(a, &[Paso::Ms(30)])?;
    }
    if identidad != 0x6530 {
        return Err(Fallo::no_soportado("no es un RT5682"));
    }
    let variante_ve = a.leer(0xf9)? == 0x6956;
    let (adc, medida, reposo) = if variante_ve { (0x13d, 0x7005, 0x2005) } else { (0x13c, 0x7005, 0x2005) };
    correr(a, &[Paso::E(0x00, 0x0000)]).con("reiniciar el RT5682")?;
    if i2c {
        // El reinicio lo saca del modo I²C.
        correr(a, &[Paso::E(0xffff, 0x0001)])?;
    }
    correr(a, &[
        Paso::E(0x08, 0x000f),
        Paso::E(0x63, 0xa2af),
        Paso::Ms(15),
        Paso::E(0x63, 0xf2af),
        Paso::E(0x94, 0x0300),
        Paso::E(0x80, 0x8000),
        Paso::E(0x61, 0x0100),
        Paso::E(0x1c1, 0x3800),
        Paso::E(0x13a, 0x3000),
        Paso::E(adc, medida),
        Paso::E(0x26, 0x686c),
        Paso::E(0x44, 0x0d0d),
        Paso::E(0x1df, 0x0321),
        Paso::E(0x1db, 0x0004),
        Paso::E(0x1de, 0x7c00),
        Paso::E(0x1e0, 0x06a1),
        Paso::E(0x2b, 0x0311),
        Paso::E(0x1de, 0x7c00),
        Paso::E(0x1de, 0xfc00),
    ])
    .con("calibrar el RT5682")?;
    if a.hasta("la calibración no termina", 0x1ea, 0x8000, 0, 600).is_err() {
        e.diario.anotar("RT5682: la calibración de los auriculares no terminó");
    }
    correr(a, &[
        Paso::E(0x63, 0x002f),
        Paso::E(0x94, 0x0080),
        Paso::E(0x80, 0x0000),
        Paso::E(0x61, 0x0000),
        Paso::E(0x13a, 0x2000),
        Paso::E(adc, reposo),
        Paso::E(0x26, 0xc0c4),
        Paso::E(0x44, 0x0c0c),
        // Ajustes de fábrica.
        Paso::T(&[
            (0x1c1, 0x1000), (0x100, 0xa020), (0x08, 0x000f), (0x156, 0x8266), (0x210, 0x22b7),
            (0x212, 0x0365), (0x215, 0x0110), (0x125, 0x0210), (0x1db, 0x0007), (0x211, 0xac00),
            (0x16, 0x0104),
        ]),
        Paso::E(0x8e, 0x0000),
        Paso::C(0x63, 0x003c, 0x002c),
        Paso::C(0xc0, 0x03c0, 0x0140),
        Paso::E(0x145, 0x0000),
        Paso::C(0x111, 0x000c, 0x0004),
        Paso::C(0x125, 0x0030, 0x0020),
        Paso::C(0x91, 0x0300, 0x0200),
        Paso::C(0x6e, 0x7000, 0x1000),
        // La detección de clavija por la pata JD1.
        Paso::C(0x14, 0x0700, 0x0600),
        Paso::C(0x11, 0x0070, 0x0040),
        Paso::E(0x10, 0xd142),
        Paso::C(0x12, 0x0080, 0x0080),
        Paso::C(0x210, 0x1000, 0x1000),
    ])
    .con("ajustes del RT5682")
}

fn formato(a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
    let x = i2s(enlace)?;
    let frecuencia = enlace.formato.frecuencia;
    if x.codec_amo {
        return Err(Fallo::no_soportado("el RT5682 dando el reloj del enlace"));
    }
    let sistema = 512 * u64::from(frecuencia);
    let p = pll(u64::from(x.reloj_bit_hz), sistema).ok_or_else(|| sin_reloj("RT5682", x, frecuencia))?;
    let (m, anulado) = match p.m {
        Some(m) => (m, 0),
        None => (0, 1),
    };
    a.cambiar(0x80, 0x0300, 0x0100)?;
    a.escribir(0x81, p.n << 7 | p.k)?;
    a.escribir(0x82, m << 12 | anulado << 11 | 0x02)?;
    a.cambiar(0x80, 0xe000, 0x2000)?;
    let forma = match x.formato {
        FormatoI2s::I2s => (0x0, 0x0000),
        FormatoI2s::JustificadoIzquierda => (0x1, 0x0800),
        FormatoI2s::DspA => (0x2, 0x1000),
        FormatoI2s::DspB => (0x3, 0x1800),
    };
    let largo = match enlace.formato.bits {
        16 => 0x00,
        24 => 0x20,
        _ => return Err(Fallo::no_soportado("esa profundidad en el RT5682")),
    };
    a.cambiar(0x70, 0x77, largo | forma.0)?;
    a.cambiar(0x7e, 0xb805, forma.1).con("formato del RT5682")?;
    // Los filtros van a 256 veces la frecuencia (la mitad del reloj del
    // sistema) y el sobremuestreo según ese reloj.
    a.cambiar(0x84, 0x0f00, 1 << 8)?;
    a.cambiar(0x85, 0x0f00, 1 << 8)?;
    let sobre = if sistema <= 24_576_000 { 1 } else { 2 };
    a.cambiar(0x73, 0xf00f, sobre << 12 | sobre)
}

/// Por SoundWire no hay formato de enlace: la frecuencia, el sobremuestreo del
/// sentido y las alimentaciones de la PLL2.
fn formato_sdw(a: &Acceso, punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
    let EnlaceDigital::SoundWire(_) = &enlace.digital else {
        return Err(Fallo::no_soportado("el RT5682 SoundWire fuera de su bus"));
    };
    let referencia = match enlace.formato.frecuencia {
        48_000 => 0x00,
        44_100 => 0x88,
        _ => return Err(Fallo::no_soportado("esa frecuencia en el RT5682 por SoundWire")),
    };
    if punto == 0 {
        a.cambiar(0x8d, 0x000f, referencia)?;
        a.cambiar(0x73, 0x000f, 0x0004)?;
    } else {
        a.cambiar(0x8d, 0x00f0, referencia)?;
        a.cambiar(0x73, 0xf000, 0x4000)?;
    }
    a.cambiar(0x65, 0x0030, 0x0030).con("PLL2 del RT5682")
}

/// La pata de la clavija se lee en alto cuando no hay nada puesto.
fn clavija(a: &Acceso) -> Result<Clavija, Fallo> {
    let puesta = a.leer(0xf0)? & 0x10 == 0;
    Ok(Clavija { auriculares: puesta, microfono: puesta })
}

const ENCENDER_AURICULARES: &[Paso] = &[
    // Referencia, con su carga rápida.
    Paso::C(0x63, 0xc000, 0x8000),
    Paso::Ms(15),
    Paso::C(0x63, 0x4000, 0x4000),
    Paso::C(0x6b, 0xc001, 0xc001),
    Paso::C(0x83, 0x3100, 0x3100),
    Paso::C(0x65, 0x0044, 0x0044),
    Paso::C(0x61, 0x8c00, 0x8c00),
    Paso::C(0x62, 0x0400, 0x0400),
    Paso::C(0x13a, 0x1000, 0x1000),
    // Los mezcladores digitales.
    Paso::C(0x29, 0x4040, 0x0000),
    Paso::C(0x2a, 0x8020, 0x0000),
    Paso::C(0x63, 0x8003, 0x8003),
    // Encendido del amplificador de auriculares.
    Paso::C(0x03, 0x8000, 0x0000),
    Paso::C(0x1db, 0x0010, 0x0010),
    Paso::C(0x8e, 0x0060, 0x0060),
    Paso::C(0x100, 0x00c0, 0x0080),
    Paso::C(0x03, 0x6000, 0x6000),
    Paso::Ms(5),
    Paso::C(0x125, 0x0700, 0x0400),
    Paso::C(0x8e, 0x0009, 0x0009),
    Paso::C(0x02, 0x8080, 0x0000),
];

const APAGAR_AURICULARES: &[Paso] = &[
    Paso::C(0x02, 0x8080, 0x8080),
    Paso::C(0x03, 0x6000, 0x0000),
    Paso::C(0x125, 0x0700, 0x0200),
    Paso::C(0x8e, 0x0069, 0x0000),
    Paso::C(0x100, 0x00c0, 0x0000),
    Paso::C(0x61, 0x0c00, 0x0000),
    Paso::C(0x62, 0x0400, 0x0000),
    Paso::C(0x13a, 0x1000, 0x0000),
];

const ENCENDER_MICROFONO: &[Paso] = &[
    Paso::C(0x63, 0xc000, 0x8000),
    Paso::Ms(15),
    Paso::C(0x63, 0x4000, 0x4000),
    Paso::C(0x64, 0x0c02, 0x0c02),
    Paso::C(0x6b, 0x0001, 0x0001),
    Paso::C(0x83, 0x2104, 0x2104),
    Paso::C(0x13b, 0x1000, 0x1000),
    Paso::C(0x3c, 0x0080, 0x0000),
    Paso::C(0x61, 0x8010, 0x8010),
    Paso::C(0x62, 0x8000, 0x8000),
    Paso::C(0x63, 0x8000, 0x8000),
    Paso::C(0x26, 0x8080, 0x0000),
    Paso::C(0x70, 0x8000, 0x0000),
    Paso::C(0x1c, 0x8080, 0x0000),
];

const APAGAR_MICROFONO: &[Paso] = &[
    Paso::C(0x1c, 0x8080, 0x8080),
    Paso::C(0x70, 0x8000, 0x8000),
    Paso::C(0x64, 0x0c00, 0x0000),
    Paso::C(0x62, 0x8000, 0x0000),
    Paso::C(0x61, 0x0010, 0x0000),
];

pub static RT5682: Tabla = Tabla {
    nombre: "RT5682",
    admite: ADMITE,
    carga: Some(arranque),
    formato: Some(formato),
    clavija: Some(clavija),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 0),
            encender: ENCENDER_AURICULARES,
            apagar: APAGAR_AURICULARES,
            volumen: Some(Volumen {
                campos: &[(0x19, 0xfe00), (0x19, 0x00fe)],
                escala: VOLUMEN,
                mudo: &[Paso::C(0x02, 0x8080, 0x8080)],
                suena: &[Paso::C(0x02, 0x8080, 0x0000)],
                escribir: None,
            }),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono de la diadema", 2, 0),
            encender: ENCENDER_MICROFONO,
            apagar: APAGAR_MICROFONO,
            volumen: None,
        },
    ],
    informe: &[("identidad", 0xff), ("clavija", 0xf0)],
    ..BASE
};

/// Los mismos caminos por sus puertos SoundWire 1 (ida) y 2 (vuelta).
pub static RT5682_SDW: Tabla = Tabla {
    nombre: "RT5682",
    admite: Admite { frecuencias: &[44_100, 48_000], profundidades: &[16, 24] },
    carga: Some(arranque_sdw),
    formato: Some(formato_sdw),
    clavija: Some(clavija),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 1),
            encender: ENCENDER_AURICULARES,
            apagar: APAGAR_AURICULARES,
            volumen: Some(Volumen {
                campos: &[(0x19, 0xfe00), (0x19, 0x00fe)],
                escala: VOLUMEN,
                mudo: &[Paso::C(0x02, 0x8080, 0x8080)],
                suena: &[Paso::C(0x02, 0x8080, 0x0000)],
                escribir: None,
            }),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono de la diadema", 2, 2),
            encender: ENCENDER_MICROFONO,
            apagar: APAGAR_MICROFONO,
            volumen: None,
        },
    ],
    apagado: &[Paso::C(0x65, 0x0030, 0x0000)],
    informe: &[("identidad", 0xff), ("clavija", 0xf0)],
    ..BASE
};
