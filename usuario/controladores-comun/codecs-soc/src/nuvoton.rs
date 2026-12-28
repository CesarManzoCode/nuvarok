//! Nuvoton NAU8825: códec de auriculares y micrófono por I²C (registros de 16
//! bits). Su reloj interno sale de un FLL que toma el reloj de bit del enlace.

use controlador::familias::sonido::{Enlace, FormatoI2s, TipoPunto};
use controlador::{Con, Fallo};

use crate::acceso::Acceso;
use crate::chip::{Admite, Clavija, DefPunto, Entorno, Escala, i2s, sin_reloj};
use crate::tabla::{BASE, Camino, Paso, Tabla, Volumen, correr};

const RELOJES: u32 = 0x03;
const ADMITE: Admite = Admite { frecuencias: &[44_100, 48_000, 96_000], profundidades: &[16, 24] };
/// Atenuación de los auriculares: de 0 a -54 dB en 63 pasos.
const AURICULARES: Escala = Escala { cero: 0, minimo: 0x3f, paso: -86 };

/// Divisores previos de la referencia, con su código.
const PREVIOS: [(u64, u32); 4] = [(1, 0), (2, 1), (4, 2), (8, 3)];
/// Razón del FLL según la referencia.
const RAZONES: [(u64, u32); 7] =
    [(512_000, 0x01), (256_000, 0x02), (128_000, 0x04), (64_000, 0x08), (32_000, 0x10), (8_000, 0x20), (4_000, 0x40)];
/// Divisores del oscilador hacia el reloj del sistema, con su código.
const DIVISORES: [(u64, u32); 13] = [
    (1, 0x0), (2, 0x2), (4, 0x3), (8, 0x4), (16, 0x5), (32, 0x6), (3, 0x7), (6, 0xa), (12, 0xb), (24, 0xc),
    (48, 0xd), (96, 0xe), (5, 0xf),
];
/// Márgenes de la referencia y del oscilador.
const REFERENCIA_MAXIMA: u64 = 13_500_000;
const OSCILADOR: core::ops::Range<u64> = 90_000_001..124_000_000;

/// Programa el FLL para sacar 256 veces la frecuencia a partir de `entrada`.
fn fll(a: &Acceso, entrada: u64, frecuencia: u64) -> Result<(), Fallo> {
    let fuera = || Fallo::no_soportado("el NAU8825 no puede sacar su reloj de ese reloj de bit");
    let &(previo, codigo_previo) = PREVIOS.iter().find(|p| entrada / p.0 <= REFERENCIA_MAXIMA).ok_or_else(fuera)?;
    let referencia = entrada / previo;
    let &(_, razon) = RAZONES.iter().find(|r| referencia >= r.0).ok_or_else(fuera)?;
    let mut mejor = (0u64, 0u32);
    for &(divisor, codigo) in &DIVISORES {
        let v = 256 * frecuencia * 2 * divisor;
        if OSCILADOR.contains(&v) && v > mejor.0 {
            mejor = (v, codigo);
        }
    }
    if mejor.0 == 0 {
        return Err(fuera());
    }
    // La revisión C usa 24 bits de fracción y la primera 16.
    let bits: u32 = if a.leer(0x58)? & 0x3 == 0 { 16 } else { 24 };
    let cociente = (mejor.0 << bits) / (referencia * u64::from(razon)).max(1);
    let entera = ((cociente >> bits) & 0x3ff) as u32;
    let fraccion = (cociente & ((1u64 << bits) - 1)) as u32;
    a.cambiar(RELOJES, 0x800f, mejor.1)?;
    a.cambiar(0x04, 0x1c7f, razon | (0x6 << 10))?;
    if bits == 16 {
        a.escribir(0x05, fraccion)?;
    } else {
        a.escribir(0x5a, fraccion & 0xffff)?;
        a.escribir(0x5b, (fraccion >> 16) & 0xff)?;
    }
    a.cambiar(0x06, 0x3ff, entera)?;
    a.cambiar(0x07, 0x0c00, codigo_previo << 10)?;
    a.cambiar(0x08, 0x2000, 0)?;
    a.cambiar(0x09, 0x8000, 0)?;
    if fraccion != 0 {
        a.cambiar(0x08, 0xd000, 0xc000)?;
        a.cambiar(0x09, 0x6000, 0x6000)?;
    } else {
        a.cambiar(0x08, 0xd000, 0x1000)?;
        a.cambiar(0x09, 0x6000, 0)?;
    }
    correr(a, &[Paso::Ms(2), Paso::C(RELOJES, 0x8000, 0x8000)])
}

fn formato(a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
    let x = i2s(enlace)?;
    let frecuencia = enlace.formato.frecuencia;
    if x.reloj_bit_hz == 0 {
        return Err(sin_reloj("NAU8825", x, frecuencia));
    }
    let (forma, extra) = match x.formato {
        FormatoI2s::I2s => (0x2, 0),
        FormatoI2s::JustificadoIzquierda => (0x1, 0),
        FormatoI2s::DspA => (0x3, 0),
        FormatoI2s::DspB => (0x3, 0x40),
    };
    let largo = match enlace.formato.bits {
        16 => 0x0,
        24 => 0x8,
        32 => 0xc,
        _ => return Err(Fallo::no_soportado("esa profundidad en el NAU8825")),
    };
    a.cambiar(0x1c, 0xcf, forma | extra | largo)?;
    a.cambiar(0x1d, 0x08, if x.codec_amo { 0x08 } else { 0 })?;
    // Sobremuestreo de 64 en los dos sentidos.
    a.cambiar(RELOJES, 0x00f0, 0x00a0)?;
    // La referencia del FLL es el reloj de bit.
    a.cambiar(0x06, 0xfc00, 0x0800 | (0xf << 12))?;
    fll(a, u64::from(x.reloj_bit_hz), u64::from(frecuencia)).con("reloj del NAU8825")
}

fn arranque(a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
    correr(a, &[
        Paso::E(0x00, 0x00),
        Paso::E(0x00, 0x00),
        Paso::E(0x02, 0x0001),
        // Referencia y polarización.
        Paso::C(0x66, 0x40, 0x40),
        Paso::C(0x76, 0x1000, 0x1000),
        Paso::C(0x66, 0x30, 0x20),
        Paso::C(0x76, 0x2340, 0x2340),
        // La pata de la clavija, con su filtro de rebotes.
        Paso::C(0x1a, 0x0b00, 0x0300),
        Paso::C(0x0d, 0xfe, 0xe0),
        Paso::C(0x0f, 0x67ff, 0x67ff),
        Paso::C(0x74, 0x07, 0x06),
        Paso::C(0x2b, 0x13, 0x01),
        Paso::C(0x2c, 0x07, 0x00),
        Paso::C(0x80, 0x300, 0x300),
        Paso::C(0x66, 0x300, 0x300),
        Paso::C(0x2c, 0x80, 0x80),
        Paso::C(0x6a, 0x1003, 0x1003),
        Paso::C(0x50, 0x3f00, 0x2000),
        Paso::C(0x73, 0x7c, 0x2c),
        Paso::C(0x33, 0x200, 0x000),
        Paso::C(0x34, 0x200, 0x200),
        Paso::C(0x1e, 0x2000, 0x2000),
        Paso::C(0x80, 0x1000, 0x0000),
    ])
    .con("arranque del NAU8825")
}

/// El chip dice si hay clavija comparando la pata con la polaridad elegida.
fn clavija(a: &Acceso) -> Result<Clavija, Fallo> {
    let polaridad = a.leer(0x0d)? & 0x02 != 0;
    let pata = a.leer(0x58)? & 0x80 != 0;
    let puesta = polaridad == pata;
    Ok(Clavija { auriculares: puesta, microfono: puesta })
}

pub static NAU8825: Tabla = Tabla {
    nombre: "NAU8825",
    admite: ADMITE,
    carga: Some(arranque),
    formato: Some(formato),
    clavija: Some(clavija),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 0),
            encender: &[
                Paso::C(0x01, 0x640, 0x640),
                Paso::C(0x7f, 0x3f, 0x3f),
                Paso::C(0x80, 0x20, 0x20),
                Paso::Ms(10),
                Paso::C(0x80, 0x400, 0x400),
                // Salida de los DAC: sin el modo de prueba y con su bomba.
                Paso::C(0x66, 0x300, 0x000),
                Paso::C(0x80, 0x300, 0x300),
                Paso::C(0x73, 0x3300, 0x3300),
                Paso::C(0x0c, 0x03, 0x00),
                Paso::C(0x50, 0x07, 0x07),
                Paso::C(0x76, 0x200, 0x000),
            ],
            apagar: &[
                Paso::C(0x31, 0x200, 0x200),
                Paso::C(0x76, 0x200, 0x200),
                Paso::C(0x50, 0x07, 0x00),
                Paso::C(0x0c, 0x03, 0x03),
                Paso::C(0x73, 0x3300, 0x0000),
                Paso::C(0x66, 0x300, 0x300),
                Paso::C(0x80, 0x300, 0x000),
                Paso::C(0x80, 0x400, 0x000),
                Paso::C(0x80, 0x20, 0x00),
                Paso::C(0x7f, 0x3f, 0x00),
            ],
            volumen: Some(Volumen {
                campos: &[(0x32, 0x0fc0), (0x32, 0x003f)],
                escala: AURICULARES,
                mudo: &[Paso::C(0x31, 0x200, 0x200)],
                suena: &[Paso::C(0x31, 0x200, 0x000)],
                escribir: None,
            }),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono de la diadema", 2, 0),
            encender: &[
                Paso::C(0x01, 0x80, 0x80),
                Paso::C(0x1d, 0x8000, 0x0000),
                Paso::C(0x72, 0x40, 0x40),
                Paso::C(0x7f, 0x4000, 0x4000),
                Paso::C(0x77, 0xc000, 0xc000),
                Paso::C(0x76, 0x800, 0x800),
                Paso::Ms(40),
                Paso::C(0x76, 0x800, 0x000),
                Paso::C(0x77, 0xc000, 0x0000),
                Paso::Ms(10),
                Paso::C(0x01, 0x100, 0x100),
            ],
            apagar: &[
                Paso::C(0x01, 0x180, 0x000),
                Paso::C(0x1d, 0x8000, 0x8000),
                Paso::C(0x72, 0x40, 0x00),
                Paso::C(0x7f, 0x4000, 0x0000),
            ],
            volumen: None,
        },
    ],
    apagado: &[Paso::C(0x66, 0x40, 0x00), Paso::C(0x76, 0x1000, 0x0000)],
    informe: &[("identidad", 0x58), ("estado", 0x82)],
    ..BASE
};
