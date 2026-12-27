//! Everest ES8316 y ES8336 (el mismo mapa de registros): códec por I²C de
//! muchos portátiles Intel, con el enlace I²S como esclavo.

use controlador::familias::sonido::{Enlace, FormatoI2s, TipoPunto};
use controlador::Fallo;

use crate::acceso::Acceso;
use crate::chip::{Admite, Clavija, DefPunto, Entorno, Escala, i2s, sin_reloj};
use crate::tabla::{BASE, Camino, Paso, Tabla, Volumen};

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
