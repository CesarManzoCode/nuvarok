//! Everest ES8316/ES8336 (el mismo mapa de registros) y ES8326: códecs por I²C de
//! muchos portátiles Intel, con el enlace I²S como esclavo.

use alloc::format;

use controlador::familias::sonido::{Enlace, FormatoI2s, TipoPunto};
use controlador::{Con, Fallo};

use crate::acceso::Acceso;
use crate::chip::{Admite, Clavija, DefPunto, Entorno, Escala, i2s, sin_reloj};
use crate::tabla::{BASE, Camino, Paso, Tabla, Volumen, correr};

const REINICIO: u32 = 0x00;
const RELOJES: u32 = 0x01;
const BCLK: u32 = 0x09;
const DATOS_ADC: u32 = 0x0a;
const DATOS_DAC: u32 = 0x0b;
const ENERGIA: u32 = 0x0d;
const MEZCLA_HP: u32 = 0x14;
const ENERGIA_MEZCLA: u32 = 0x15;
const BOMBA_SALIDA: u32 = 0x17;
const HP_CALIBRAR: u32 = 0x18;
const HP_ENERGIA: u32 = 0x19;
const HP_BOMBA: u32 = 0x1a;
const ADC_ENTRADA: u32 = 0x22;
const DAC_ENERGIA: u32 = 0x2f;
const DAC_AJUSTE: u32 = 0x30;
const ESTADO_PINES: u32 = 0x4f;

/// Relaciones reloj maestro / frecuencia que sirven.
const RELACIONES: [u32; 7] = [256, 384, 400, 500, 512, 768, 1024];

/// El volumen digital baja 0,5 dB por paso desde 0.
const DIGITAL: Escala = Escala { cero: 0, minimo: 0xc0, paso: -50 };

/// Con el reloj maestro dado se prueba primero a la mitad y después entero.
fn formato(a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
    let x = i2s(enlace)?;
    let f = enlace.formato.frecuencia;
    let sirve = |reloj: u32| f != 0 && reloj % f == 0 && RELACIONES.contains(&(reloj / f));
    let (reloj, mitad) = if sirve(x.reloj_maestro_hz / 2) {
        (x.reloj_maestro_hz / 2, true)
    } else if sirve(x.reloj_maestro_hz) {
        (x.reloj_maestro_hz, false)
    } else {
        return Err(sin_reloj("ES8316", x, f));
    };
    if x.formato != FormatoI2s::I2s {
        return Err(Fallo::no_soportado("en el ES8316 solo la trama I²S"));
    }
    let largo = match enlace.formato.bits {
        16 => 0x0c,
        24 => 0x00,
        32 => 0x10,
        _ => return Err(Fallo::no_soportado("esa profundidad en el ES8316")),
    };
    a.cambiar(RELOJES, 0x80, if mitad { 0x80 } else { 0 })?;
    let trama = reloj / f;
    let por_bit = (trama / 4 / enlace.formato.bits.max(1)).min(0x1f);
    a.cambiar(BCLK, 0x9f, por_bit | if x.codec_amo { 0x80 } else { 0 })?;
    a.cambiar(DATOS_DAC, 0x1f, largo)?;
    a.cambiar(DATOS_ADC, 0x1f, largo)?;
    a.cambiar(0x04, 0x0f, trama >> 8)?;
    a.escribir(0x05, trama & 0xff)?;
    a.cambiar(0x06, 0x0f, trama >> 8)?;
    a.escribir(0x07, trama & 0xff)?;
    // Entradas de reloj maestro y de bit.
    a.cambiar(RELOJES, 0x60, 0x60)
}

fn clavija(a: &Acceso) -> Result<Clavija, Fallo> {
    let pines = a.leer(ESTADO_PINES)?;
    let puesta = pines & 0x04 == 0;
    Ok(Clavija { auriculares: puesta, microfono: puesta && pines & 0x02 != 0 })
}

const ADMITE: Admite = Admite { frecuencias: &[44_100, 48_000], profundidades: &[16, 24] };

const fn volumen_dac() -> Volumen {
    Volumen {
        campos: &[(0x33, 0xff), (0x34, 0xff)],
        escala: DIGITAL,
        mudo: &[Paso::C(DAC_AJUSTE, 0x20, 0x20)],
        suena: &[Paso::C(DAC_AJUSTE, 0x20, 0)],
        escribir: None,
    }
}

const fn volumen_adc() -> Volumen {
    Volumen { campos: &[(0x27, 0xff)], escala: DIGITAL, mudo: &[], suena: &[], escribir: None }
}

/// Alimentación, convertidor y el reloj que la grabación necesita.
const fn microfono(nombre: &'static str, encender: &'static [Paso]) -> Camino {
    Camino {
        def: DefPunto::entrada(TipoPunto::Microfono, nombre, 2, 0),
        encender,
        apagar: &[Paso::C(ADC_ENTRADA, 0xc0, 0xc0), Paso::C(RELOJES, 0x08, 0), Paso::C(ENERGIA, 0x26, 0x26)],
        volumen: Some(volumen_adc()),
    }
}

pub static ES8316: Tabla = Tabla {
    nombre: "ES8316",
    admite: ADMITE,
    arranque: &[
        Paso::E(REINICIO, 0x3f),
        Paso::Ms(5),
        Paso::E(REINICIO, 0x80),
        Paso::Ms(30),
        // Valores del fabricante: sin el primero no hay sonido.
        Paso::E(0x0c, 0xff),
        Paso::E(0x03, 0x32),
    ],
    formato: Some(formato),
    clavija: Some(clavija),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares y altavoces", 2, 0),
            encender: &[
                // Referencia del DAC, polarización y alimentación analógica.
                Paso::C(ENERGIA, 0x19, 0),
                Paso::C(RELOJES, 0x14, 0x14),
                Paso::C(DAC_ENERGIA, 0x11, 0),
                // Cada DAC a su mezclador de auriculares, a 0 dB.
                Paso::C(MEZCLA_HP, 0xcc, 0x88),
                Paso::E(0x16, 0xbb),
                Paso::C(ENERGIA_MEZCLA, 0x33, 0),
                Paso::C(HP_BOMBA, 0x20, 0),
                Paso::C(BOMBA_SALIDA, 0x44, 0x44),
                Paso::C(BOMBA_SALIDA, 0x22, 0x22),
                Paso::C(HP_CALIBRAR, 0xbb, 0),
                Paso::C(HP_ENERGIA, 0x04, 0),
            ],
            apagar: &[
                Paso::C(DAC_AJUSTE, 0x20, 0x20),
                Paso::C(BOMBA_SALIDA, 0x66, 0),
                Paso::C(HP_ENERGIA, 0x04, 0x04),
                Paso::C(HP_BOMBA, 0x20, 0x20),
                Paso::C(ENERGIA_MEZCLA, 0x33, 0x33),
                Paso::C(DAC_ENERGIA, 0x11, 0x11),
            ],
            volumen: Some(volumen_dac()),
        },
        microfono(
            "Micrófono 1",
            &[
                Paso::C(ENERGIA, 0x3e, 0),
                Paso::C(RELOJES, 0x0c, 0x0c),
                Paso::C(ADC_ENTRADA, 0xf0, 0x00),
                Paso::C(DATOS_ADC, 0x40, 0),
            ],
        ),
        microfono(
            "Micrófono 2",
            &[
                Paso::C(ENERGIA, 0x3e, 0),
                Paso::C(RELOJES, 0x0c, 0x0c),
                Paso::C(ADC_ENTRADA, 0xf0, 0x10),
                Paso::C(DATOS_ADC, 0x40, 0),
            ],
        ),
    ],
    apagado: &[Paso::C(ENERGIA, 0x3f, 0x3f), Paso::C(RELOJES, 0x1c, 0)],
    informe: &[("energía", ENERGIA), ("pines", ESTADO_PINES)],
    ..BASE
};

// --- ES8326 --------------------------------------------------------------------------------------

/// Calibración del desfase de los auriculares (revisiones B en adelante).
fn es8326_calibrar(a: &Acceso) -> Result<(), Fallo> {
    correr(a, &[
        Paso::E(0x02, 0xc0),
        Paso::E(0x04, 0x03),
        Paso::E(0x06, 0x30),
        Paso::E(0x07, 0xed),
        Paso::E(0x09, 0x08),
        Paso::E(0x0e, 0xc1),
        Paso::E(0x14, 0x03),
        Paso::E(0x1c, 0x7f),
        Paso::E(0x22, 0x23),
        Paso::E(0x25, 0x88),
        Paso::Ms(15),
        Paso::E(0x4a, 0x8c),
        Paso::Ms(15),
        Paso::E(0x00, 0xc0),
        Paso::Ms(15),
        Paso::E(0x4a, 0x00),
    ])?;
    if a.leer(0xfc)? & 0xf0 != 0x40 {
        correr(a, &[Paso::Ms(200)])?;
    }
    correr(a, &[Paso::E(0x27, 0xd4), Paso::Ms(200), Paso::E(0x27, 0x4d), Paso::Ms(200), Paso::E(0x27, 0x00)])?;
    let (izquierdo, derecho) = (a.leer(0x4b)?, a.leer(0x4c)?);
    a.escribir(0x4a, 0x8c)?;
    a.escribir(0x4b, izquierdo)?;
    a.escribir(0x4c, derecho)?;
    a.escribir(0x02, 0x00)
}

fn es8326_arranque(a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
    correr(a, &[
        Paso::E(0x00, 0x1f),
        Paso::E(0x18, 0x3e),
        Paso::E(0x19, 0xf0),
        Paso::Ms(15),
        Paso::E(0x56, 0xd9),
        Paso::E(0x1b, 0xd8),
        Paso::E(0x57, 0x83),
        Paso::E(0x03, 0x05),
        Paso::E(0x0c, 0x89),
        Paso::E(0x01, 0x7f),
        Paso::E(0x00, 0x17),
        Paso::E(0xf7, 0x3d),
        Paso::E(0xf9, 0x00),
        Paso::E(0x26, 0xc4),
        Paso::E(0x24, 0xa7),
        Paso::Ms(5),
        Paso::E(0x28, 0x23),
        Paso::E(0x28, 0x33),
        Paso::E(0x24, 0xa1),
        Paso::E(0x02, 0x00),
        Paso::E(0x10, 0xc4),
        Paso::E(0x11, 0x81),
        Paso::E(0x12, 0x00),
    ])?;
    let revision = a.leer(0xff).con("leer la revisión del ES8326")?;
    let b = revision >= 3;
    e.diario.anotar(format!("ES8326 revisión {}", revision));
    if b {
        es8326_calibrar(a)?;
    }
    correr(a, &[
        Paso::E(0x55, 0xaa),
        Paso::E(0x4e, 0x00),
        Paso::E(0x27, 0x00),
        Paso::E(0x19, 0xf0),
        Paso::E(0x1c, 0x7f),
        Paso::E(0x22, 0x03),
        Paso::E(0x4d, 0x08),
        Paso::E(0x4f, 0x15),
        // Detección de la clavija por la pata 9, con su tipo automático.
        Paso::E(0x57, if b { 0x91 } else { 0x95 }),
        Paso::Ms(80),
        Paso::C(0x57, 0x03, 0x00),
        Paso::E(0x59, 0x00),
        Paso::E(0x5a, 0x00),
        Paso::E(0x5b, 0x00),
        Paso::E(0x16, 0x00),
        Paso::E(0x00, 0x80),
        Paso::C(0x23, 0x30, 0x10),
        Paso::C(0x14, 0x03, 0x03),
        Paso::E(0x15, 0x0f),
        Paso::E(0x0f, 0xff),
        Paso::E(0x2a, 0x44),
        Paso::E(0x2b, 0x66),
    ])?;
    if b {
        correr(a, &[Paso::C(0x1b, 0x73, 0x10), Paso::C(0x18, 0x40, 0x40)])?;
    }
    correr(a, &[Paso::C(0x34, 0x0f, 0x04), Paso::C(0x35, 0x0f, 0x04), Paso::Ms(200), Paso::E(0x58, 0x08)])
}

/// Los divisores de los relojes (registros 4 a 0x0b) para cada reloj maestro y
/// frecuencia de la revisión 3.
const ES8326_RELOJES: &[(u32, u32, [u32; 8])] = &[
    (11_289_600, 44_100, [0xe0, 0x01, 0x01, 0x2d, 0x48, 0x08, 0x1f, 0x1f]),
    (12_288_000, 48_000, [0x01, 0x00, 0x10, 0x2d, 0x2a, 0x2a, 0x1f, 0x1f]),
    (19_200_000, 48_000, [0xe4, 0x04, 0x35, 0x6d, 0xca, 0x0a, 0x1f, 0x1f]),
];

fn es8326_formato(a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
    let x = i2s(enlace)?;
    let f = enlace.formato.frecuencia;
    let Some((_, _, divisores)) = ES8326_RELOJES.iter().find(|r| r.0 == x.reloj_maestro_hz && r.1 == f) else {
        return Err(sin_reloj("ES8326", x, f));
    };
    let trama = match x.formato {
        FormatoI2s::I2s => 0x00,
        FormatoI2s::JustificadoIzquierda => 0x01,
        FormatoI2s::DspA => 0x03,
        FormatoI2s::DspB => 0x23,
    };
    let largo = match enlace.formato.bits {
        16 => 0x0c,
        24 => 0x00,
        32 => 0x10,
        _ => return Err(Fallo::no_soportado("esa profundidad en el ES8326")),
    };
    for (i, &v) in divisores.iter().enumerate() {
        a.escribir(0x04 + i as u32, v)?;
    }
    a.cambiar(0x13, 0x3f, trama | largo)?;
    if x.codec_amo {
        a.cambiar(0x00, 0x40, 0x40)?;
    }
    Ok(())
}

fn es8326_clavija(a: &Acceso) -> Result<Clavija, Fallo> {
    let puesta = a.leer(0xfb)? & 0x02 != 0;
    Ok(Clavija { auriculares: puesta, microfono: puesta })
}

/// El volumen digital sube 0,5 dB por paso; 0 dB en 0xbf.
const ES8326_DIGITAL: Escala = Escala { cero: 0xbf, minimo: 0, paso: 50 };

pub static ES8326: Tabla = Tabla {
    nombre: "ES8326",
    admite: ADMITE,
    carga: Some(es8326_arranque),
    formato: Some(es8326_formato),
    clavija: Some(es8326_clavija),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares y altavoces", 2, 0),
            encender: &[
                // Los dos DAC con energía y hacia el mezclador de auriculares.
                Paso::C(0x16, 0x03, 0x00),
                Paso::C(0x25, 0x88, 0x88),
                Paso::C(0x02, 0xc0, 0x00),
                Paso::C(0x07, 0x80, 0x00),
                Paso::C(0x4d, 0x01, 0x01),
                Paso::Ms(2),
                Paso::C(0x4d, 0x01, 0x00),
                Paso::Ms(2),
                Paso::C(0x28, 0x30, 0x20),
                Paso::C(0x28, 0x30, 0x30),
                Paso::E(0x24, 0xa1),
                Paso::E(0x27, 0x77),
                Paso::C(0x14, 0x03, 0x00),
            ],
            apagar: &[Paso::E(0x27, 0x00), Paso::C(0x14, 0x03, 0x03), Paso::C(0x28, 0x30, 0x00)],
            volumen: Some(Volumen {
                campos: &[(0x50, 0xff), (0xf4, 0xff)],
                escala: ES8326_DIGITAL,
                mudo: &[Paso::C(0x14, 0x03, 0x03)],
                suena: &[Paso::C(0x14, 0x03, 0x00)],
                escribir: None,
            }),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono", 2, 0),
            encender: &[
                Paso::C(0x02, 0xc0, 0x00),
                Paso::C(0x07, 0x80, 0x00),
                Paso::Ms(300),
                Paso::C(0x1b, 0x70, 0x70),
                Paso::C(0x18, 0x40, 0x00),
                Paso::C(0x15, 0x0f, 0x00),
            ],
            apagar: &[Paso::C(0x15, 0x0f, 0x0f), Paso::C(0x18, 0x40, 0x40), Paso::C(0x1b, 0x70, 0x30)],
            volumen: Some(Volumen {
                campos: &[(0x2c, 0xff), (0x2d, 0xff)],
                escala: ES8326_DIGITAL,
                mudo: &[],
                suena: &[],
                escribir: None,
            }),
        },
    ],
    apagado: &[Paso::E(0x07, 0x2d), Paso::E(0x25, 0x00), Paso::E(0x16, 0x3b), Paso::E(0x01, 0x00)],
    informe: &[("revisión", 0xff), ("clavija", 0xfb)],
    ..BASE
};
