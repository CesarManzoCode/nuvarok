//! Cirrus Logic CS42L42 por I²C (registros de 8 bits en páginas): auriculares y
//! micrófono. Su reloj sale de una PLL que toma el reloj de bit del enlace, y
//! las entradas de su tabla son las de la hoja de datos.


use controlador::familias::sonido::{Enlace, FormatoI2s, TipoPunto};
use controlador::{Con, Fallo};

use crate::acceso::Acceso;
use crate::chip::{Admite, Clavija, DefPunto, Entorno, Escala, i2s, sin_reloj};
use crate::tabla::{BASE, Camino, Paso, Tabla, Volumen, correr};

const ADMITE: Admite = Admite { frecuencias: &[44_100, 48_000], profundidades: &[16, 24] };
/// Atenuación del mezclador: 1 dB por paso; 0x3f es silencio.
const VOLUMEN: Escala = Escala { cero: 0, minimo: 0x3e, paso: -100 };

/// Los ajustes de la PLL para un reloj de bit.
struct Ajuste {
    bclk: u32,
    predivisor: u32,
    entera: u32,
    fraccion: u32,
    divisor: u32,
    /// El reloj interno que sale.
    interno: u32,
    calibracion: u32,
    /// El divisor de salida se multiplica por esto hasta que engancha.
    n: u32,
}

const fn ajuste(bclk: u32, predivisor: u32, entera: u32, fraccion: u32, interno: u32, calibracion: u32, n: u32) -> Ajuste {
    Ajuste { bclk, predivisor, entera, fraccion, divisor: 0x10, interno, calibracion, n }
}

const AJUSTES: [Ajuste; 7] = [
    ajuste(1_411_200, 0, 0x80, 0x000000, 11_289_600, 128, 2),
    ajuste(1_536_000, 0, 0x7d, 0x000000, 12_000_000, 125, 2),
    ajuste(2_822_400, 0, 0x40, 0x000000, 11_289_600, 128, 1),
    ajuste(3_072_000, 0, 0x3e, 0x800000, 12_000_000, 125, 1),
    ajuste(5_644_800, 1, 0x40, 0x000000, 11_289_600, 128, 1),
    ajuste(6_144_000, 1, 0x3e, 0x800000, 12_000_000, 125, 1),
    ajuste(6_144_000, 1, 0x40, 0x000000, 12_288_000, 128, 1),
];

fn arranque(a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
    let (alta, media, baja) = (a.leer(0x1001)?, a.leer(0x1002)?, a.leer(0x1003)?);
    let identidad = alta << 12 | media << 4 | (baja & 0xf0) >> 4;
    if identidad != 0x42a42 && identidad != 0x42a83 {
        return Err(Fallo::no_soportado(&alloc::format!("no es un CS42L42: dice {identidad:#07x}")));
    }
    correr(a, &[
        // Encendido el chip y apagados sus bloques.
        Paso::C(0x1101, 0xfd, 0xfc),
        // La detección de clavija.
        Paso::C(0x1113, 0x80, 0x80),
        Paso::C(0x1b73, 0xe3, 0xe2),
    ])
    .con("arranque del CS42L42")
}

/// Programa la PLL y pasa el chip al reloj que sale de ella.
fn reloj(a: &Acceso, x: &Ajuste) -> Result<(), Fallo> {
    // Primero al oscilador, mientras la PLL cambia.
    correr(a, &[Paso::E(0x1107, 0x00), Paso::Ms(1), Paso::C(0x1201, 0x01, 0x00), Paso::Ms(1), Paso::C(0x1501, 0x01, 0x00)])?;
    let doce = x.interno == 12_000_000;
    a.cambiar(0x1009, 0x02, if doce { 0 } else { 0x02 })?;
    a.cambiar(0x120c, 0x03, x.predivisor)?;
    a.escribir(0x1505, x.entera)?;
    a.escribir(0x1502, x.fraccion & 0xff)?;
    a.escribir(0x1503, (x.fraccion >> 8) & 0xff)?;
    a.escribir(0x1504, (x.fraccion >> 16) & 0xff)?;
    a.cambiar(0x151b, 0x03, 0x03)?;
    a.escribir(0x1508, x.divisor * x.n)?;
    a.escribir(0x150a, x.calibracion)?;
    a.cambiar(0x1501, 0x01, 0x01)?;
    if x.n > 1 {
        correr(a, &[Paso::Ms(1)])?;
        a.escribir(0x1508, x.divisor)?;
    }
    a.hasta("la PLL no engancha", 0x130e, 0x01, 0x01, 100)?;
    correr(a, &[Paso::C(0x1201, 0x01, 0x01), Paso::E(0x1107, 0x01), Paso::Ms(1)])
}

fn formato(a: &Acceso, _punto: usize, enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
    let x = i2s(enlace)?;
    let frecuencia = enlace.formato.frecuencia;
    if x.codec_amo || x.formato != FormatoI2s::I2s {
        return Err(Fallo::no_soportado("el CS42L42 solo va en I²S y sin dar el reloj"));
    }
    let bclk = x.reloj_bit_hz;
    let ajuste = AJUSTES
        .iter()
        .find(|j| j.bclk == bclk && j.interno % frecuencia == 0)
        .ok_or_else(|| sin_reloj("CS42L42", x, frecuencia))?;
    let trama = bclk / frecuencia.max(1);
    if trama % 2 != 0 || trama < 2 || trama > 0x1_0000 {
        return Err(sin_reloj("CS42L42", x, frecuencia));
    }
    reloj(a, ajuste).con("reloj del CS42L42")?;
    // La trama, con la sincronía a la mitad.
    let (periodo, ancho) = (trama - 1, trama / 2 - 1);
    a.escribir(0x1205, periodo & 0xff)?;
    a.escribir(0x1206, periodo >> 8)?;
    a.escribir(0x1203, ancho & 0xff)?;
    a.escribir(0x1204, ancho >> 8)?;
    a.cambiar(0x1208, 0x1f, 0x0a)?;
    a.cambiar(0x1207, 0x1f, 0x0c)?;
    let resolucion = match enlace.formato.bits {
        16 => 1,
        24 => 2,
        _ => return Err(Fallo::no_soportado("esa profundidad en el CS42L42")),
    };
    // Los dos canales de ida y los dos de vuelta.
    a.cambiar(0x2a02, 0x43, resolucion)?;
    a.cambiar(0x2a05, 0x43, 0x40 | resolucion)?;
    a.cambiar(0x2501, 0x0c, 0x04)?;
    a.cambiar(0x2a01, 0x3c, 0x0c)?;
    a.cambiar(0x2903, 0x4f, 0x40 | resolucion << 2 | resolucion)
}

/// El sensor de punta: 3 es puesta y 0 quitada.
fn clavija(a: &Acceso) -> Result<Clavija, Fallo> {
    let puesta = (a.leer(0x130f)? & 0x0c) >> 2 == 3;
    Ok(Clavija { auriculares: puesta, microfono: puesta })
}

pub static CS42L42: Tabla = Tabla {
    nombre: "CS42L42",
    admite: ADMITE,
    carga: Some(arranque),
    formato: Some(formato),
    clavija: Some(clavija),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 0),
            encender: &[
                Paso::C(0x1207, 0x20, 0x20),
                Paso::C(0x1101, 0x68, 0x00),
                Paso::Ms(20),
                Paso::C(0x2001, 0x0c, 0x00),
            ],
            apagar: &[Paso::C(0x2001, 0x0c, 0x0c), Paso::C(0x1101, 0x68, 0x68)],
            volumen: Some(Volumen {
                campos: &[(0x2301, 0x3f), (0x2303, 0x3f)],
                escala: VOLUMEN,
                mudo: &[Paso::C(0x2301, 0x3f, 0x3f), Paso::C(0x2303, 0x3f, 0x3f)],
                suena: &[],
                escribir: None,
            }),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono de la diadema", 2, 0),
            encender: &[
                Paso::C(0x1207, 0x20, 0x20),
                Paso::C(0x1101, 0x84, 0x00),
                Paso::Ms(20),
                Paso::C(0x2902, 0x03, 0x03),
                Paso::C(0x2901, 0x01, 0x01),
            ],
            apagar: &[
                Paso::C(0x2901, 0x01, 0x00),
                Paso::C(0x2902, 0x03, 0x00),
                Paso::C(0x1101, 0x84, 0x84),
            ],
            volumen: None,
        },
    ],
    apagado: &[
        Paso::E(0x1107, 0x00),
        Paso::Ms(1),
        Paso::C(0x1201, 0x01, 0x00),
        Paso::C(0x1501, 0x01, 0x00),
        Paso::C(0x1101, 0xfd, 0xfd),
    ],
    informe: &[("identidad", 0x1001), ("PLL", 0x130e), ("clavija", 0x130f)],
    ..BASE
};
