//! Dialog (Renesas) DA7219: códec de auriculares y micrófono por I²C. El reloj
//! interno sale de su PLL, que toma el reloj maestro como referencia y sigue al
//! reloj de trama del enlace.

use controlador::familias::sonido::{Enlace, FormatoI2s, TipoPunto};
use controlador::{Con, Fallo};

use crate::acceso::Acceso;
use crate::chip::{Admite, Clavija, DefPunto, Entorno, Escala, i2s, sin_reloj};
use crate::tabla::{BASE, Camino, Paso, Tabla, Volumen, correr};

const RELOJ_DAI: u32 = 0x2b;
const DATOS_DAI: u32 = 0x2c;

const ADMITE: Admite = Admite { frecuencias: &[44_100, 48_000, 96_000], profundidades: &[16, 24] };

/// El volumen digital del DAC: 0,75 dB por paso, 0 dB en 0x6f.
const DAC: Escala = Escala { cero: 0x6f, minimo: 8, paso: 75 };
const ADC: Escala = Escala { cero: 0x6f, minimo: 0, paso: 75 };

fn formato(a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
    let x = i2s(enlace)?;
    let frecuencia = enlace.formato.frecuencia;
    let (codigo, salida) = match frecuencia {
        44_100 => (0x0a, 90_316_800u64),
        48_000 => (0x0b, 98_304_000),
        96_000 => (0x0f, 98_304_000),
        _ => return Err(Fallo::no_soportado("esa frecuencia en el DA7219")),
    };
    // El divisor de entrada deja la referencia de la PLL entre 2 y 4,5 MHz.
    let (bits_divisor, divisor) = match x.reloj_maestro_hz {
        2_000_000..=4_500_000 => (0u32, 1u64),
        4_500_001..=9_000_000 => (1, 2),
        9_000_001..=18_000_000 => (2, 4),
        18_000_001..=36_000_000 => (3, 8),
        36_000_001..=54_000_000 => (4, 16),
        _ => return Err(sin_reloj("DA7219", x, frecuencia)),
    };
    let referencia = u64::from(x.reloj_maestro_hz) / divisor;
    let entero = salida / referencia.max(1);
    let fraccion = (salida % referencia.max(1)) * 8192 / referencia.max(1);
    a.escribir(0x17, codigo)?;
    a.escribir(0x22, ((fraccion >> 8) & 0x1f) as u32)?;
    a.escribir(0x23, (fraccion & 0xff) as u32)?;
    a.escribir(0x24, (entero & 0x7f) as u32)?;
    // Modo de seguimiento del reloj de trama (SRM).
    a.cambiar(0x20, 0xdc, (2 << 6) | (bits_divisor << 2))?;
    let (forma, inversion) = match x.formato {
        FormatoI2s::I2s => (0, 0),
        FormatoI2s::JustificadoIzquierda => (1, 0),
        // En DSP el reloj de bit va invertido; el modo A invierte además la trama.
        FormatoI2s::DspB => (3, 0x04),
        FormatoI2s::DspA => (3, 0x0c),
    };
    let largo = match enlace.formato.bits {
        16 => 0,
        24 => 2,
        32 => 3,
        _ => return Err(Fallo::no_soportado("esa profundidad en el DA7219")),
    };
    a.cambiar(RELOJ_DAI, 0x0c, inversion)?;
    // Dos canales.
    a.cambiar(DATOS_DAI, 0x3f, forma | (largo << 2) | (2 << 4))
}

fn arranque(a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
    correr(a, &[
        // Detección apagada, reinicio de los registros y sistema activo.
        Paso::C(0xc6, 0x01, 0x00),
        Paso::C(0x13, 0x80, 0x80),
        Paso::Ms(5),
        Paso::C(0xfd, 0x01, 0x00),
        Paso::C(0xfd, 0x01, 0x01),
        // Polarización maestra.
        Paso::C(0x32, 0x08, 0x08),
        // Rampas y ganancia mínima de los auriculares para no dar chasquidos.
        Paso::C(0x46, 0x20, 0x20),
        Paso::C(0x45, 0x20, 0x20),
        Paso::C(0x6b, 0x24, 0x24),
        Paso::C(0x6c, 0x24, 0x24),
        // La captura va a los dos canales del enlace.
        Paso::E(0x2a, 0x00),
        // Detección de la clavija.
        Paso::C(0xc6, 0x01, 0x01),
    ])
    .con("arranque del DA7219")
}

fn clavija(a: &Acceso) -> Result<Clavija, Fallo> {
    let estado = a.leer(0xc0)?;
    let puesta = estado & 0x01 != 0;
    Ok(Clavija { auriculares: puesta, microfono: puesta && estado & 0x02 != 0 })
}

pub static DA7219: Tabla = Tabla {
    nombre: "DA7219",
    admite: ADMITE,
    carga: Some(arranque),
    formato: Some(formato),
    clavija: Some(clavija),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 0),
            encender: &[
                // Interfaz, DAC, mezcladores, amplificadores y bomba de carga.
                Paso::C(0x2c, 0x80, 0x80),
                Paso::C(0x4b, 0x01, 0x01),
                Paso::C(0x4c, 0x01, 0x01),
                Paso::C(0x69, 0x80, 0x80),
                Paso::C(0x6a, 0x80, 0x80),
                Paso::C(0x47, 0x80, 0x80),
                Paso::C(0x6e, 0x80, 0x80),
                Paso::C(0x6f, 0x80, 0x80),
                Paso::C(0x6b, 0x88, 0x88),
                Paso::C(0x6c, 0x88, 0x88),
                Paso::C(0x94, 0x01, 0x00),
                Paso::Ms(30),
                Paso::C(0x6b, 0x44, 0x00),
                Paso::C(0x6c, 0x44, 0x00),
            ],
            apagar: &[
                Paso::C(0x6b, 0x04, 0x04),
                Paso::C(0x6c, 0x04, 0x04),
                Paso::Ms(30),
                Paso::C(0x6b, 0x88, 0x00),
                Paso::C(0x6c, 0x88, 0x00),
                Paso::C(0x6e, 0x80, 0x00),
                Paso::C(0x6f, 0x80, 0x00),
                Paso::C(0x47, 0x80, 0x00),
                Paso::C(0x69, 0x80, 0x00),
                Paso::C(0x6a, 0x80, 0x00),
                Paso::C(0x94, 0x01, 0x01),
            ],
            volumen: Some(Volumen {
                campos: &[(0x45, 0x7f), (0x46, 0x7f)],
                escala: DAC,
                mudo: &[Paso::C(0x69, 0x40, 0x40), Paso::C(0x6a, 0x40, 0x40)],
                suena: &[Paso::C(0x69, 0x40, 0x00), Paso::C(0x6a, 0x40, 0x00)],
                escribir: None,
            }),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono de la diadema", 2, 0),
            encender: &[
                Paso::C(0x62, 0x08, 0x08),
                Paso::C(0x63, 0x80, 0x80),
                Paso::C(0x65, 0x88, 0x88),
                Paso::C(0x67, 0x80, 0x80),
                Paso::C(0x3a, 0x80, 0x80),
                Paso::C(0x33, 0x01, 0x01),
                Paso::C(0x2c, 0x80, 0x80),
                Paso::C(0x2d, 0x40, 0x40),
                Paso::C(0x94, 0x01, 0x00),
                Paso::C(0x63, 0x40, 0x00),
                Paso::C(0x67, 0x40, 0x00),
            ],
            apagar: &[
                Paso::C(0x63, 0xc0, 0x40),
                Paso::C(0x67, 0xc0, 0x40),
                Paso::C(0x65, 0x88, 0x00),
                Paso::C(0x3a, 0x80, 0x00),
                Paso::C(0x62, 0x08, 0x00),
            ],
            volumen: Some(Volumen { campos: &[(0x36, 0x7f)], escala: ADC, mudo: &[], suena: &[], escribir: None }),
        },
    ],
    apagado: &[Paso::C(0x32, 0x08, 0x00)],
    informe: &[("revisión", 0x83), ("accesorio", 0xc0)],
    ..BASE
};
