//! Realtek SDCA: RT711-SDCA, RT712 (y 713, 716, 717), RT715-SDCA (y 714) y
//! RT722. Sus controles son los de SDCA; los ajustes privados van por índices de
//! 16 bits, y el volumen en centésimas de dB con signo (Q8.8).

use controlador::familias::sonido::TipoPunto;
use controlador::{Con, Fallo};

use biblioteca as nv;
use nv::tiempo::Duracion;

use crate::acceso::Acceso;
use crate::chip::{A_48K, Clavija, DefPunto, Entorno, Escala};
use crate::tabla::{BASE, Camino, Paso, Tabla, Volumen, correr, escribir16, leer16};

/// Ganancia: 0,75 dB por unidad; 0 dB en 0x57 al sonar y en 0x17 al grabar.
const SALIDA: Escala = Escala { cero: 0x57, minimo: 0, paso: 75 };
const ENTRADA: Escala = Escala { cero: 0x17, minimo: 0, paso: 75 };
/// 0,75 dB en Q8.8.
const PASO_Q88: i32 = 0xc0;
/// Índice de reloj de 48 kHz.
const A48: u32 = 0x09;

/// Silencia o no los canales y escribe su ganancia.
fn ganancia(a: &Acceso, mudos: &[u32], volumenes: &[u32], crudo: u32, cero: i32, silencio: bool) -> Result<(), Fallo> {
    let q = ((crudo.min(0x7f) as i32 - cero) * PASO_Q88) as i16 as u16;
    for &r in volumenes {
        escribir16(a, r, q)?;
    }
    for &r in mudos {
        a.escribir(r, u32::from(silencio))?;
    }
    Ok(())
}

// Unidades de función comunes: auriculares (FU05), micrófono de diadema (FU0F),
// altavoz (FU06) y micrófonos digitales (FU1E).
fn auriculares(a: &Acceso, v: u32, s: bool) -> Result<(), Fallo> {
    ganancia(a, &[0x4040_0289, 0x4040_028a], &[0x4040_0291, 0x4040_0292], v, SALIDA.cero, s)
}
fn diadema(a: &Acceso, v: u32, s: bool) -> Result<(), Fallo> {
    ganancia(a, &[0x4040_0789, 0x4040_078a], &[0x4040_0791, 0x4040_0792], v, ENTRADA.cero, s)
}
fn altavoz(a: &Acceso, v: u32, s: bool) -> Result<(), Fallo> {
    ganancia(a, &[0x4100_0309, 0x4100_030a], &[0x4100_0311, 0x4100_0312], v, SALIDA.cero, s)
}
fn digitales(a: &Acceso, v: u32, s: bool) -> Result<(), Fallo> {
    ganancia(a, &[0x4080_0f09, 0x4080_0f0a], &[0x4080_0f11, 0x4080_0f12], v, ENTRADA.cero, s)
}
/// Los dos conversores del RT715-SDCA que van al puerto 4.
fn arreglo_715(a: &Acceso, v: u32, s: bool) -> Result<(), Fallo> {
    ganancia(a, &[0x4080_0509, 0x4080_050a], &[0x4080_0511, 0x4080_0512], v, ENTRADA.cero, s)
}

const fn volumen(escala: Escala, escribir: fn(&Acceso, u32, bool) -> Result<(), Fallo>) -> Volumen {
    Volumen { campos: &[], escala, mudo: &[], suena: &[], escribir: Some(escribir) }
}

/// El modo que detectó el chip en la clavija (3: auriculares; 5: con
/// micrófono) se le confirma como el elegido.
fn clavija(a: &Acceso) -> Result<Clavija, Fallo> {
    let modo = a.leer(0x4060_0490)?;
    if modo != 0 {
        a.escribir(0x4060_0488, modo)?;
    }
    Ok(Clavija { auriculares: modo == 3 || modo == 5, microfono: modo == 5 })
}

/// Espera a que la calibración borre su disparo; si no acaba, queda anotado y
/// se sigue (los altavoces suenan con los valores de fábrica).
fn calibrar(a: &Acceso, e: &mut Entorno, registro: u32, disparo: u16) -> Result<(), Fallo> {
    for _ in 0..100 {
        nv::hilo::dormir(Duracion::desde_ms(10));
        if leer16(a, registro)? & disparo == 0 {
            return Ok(());
        }
    }
    e.diario.anotar("la calibración de la salida no terminó en 1 s");
    Ok(())
}

// --- RT722 --------------------------------------------------------------------------------------

const RT722_REINICIO: &[Paso] = &[Paso::MC(0x0200_001a, 0x4000, 0x4000), Paso::MC(0x0610_0008, 0x1, 0x1)];

const RT722_MICROFONOS: &[Paso] = &[
    Paso::M(0x0610_0025, 0x2a29),
    Paso::M(0x0610_0026, 0x2a00),
    Paso::M(0x0610_0028, 0x2a2a),
    Paso::M(0x0610_0010, 0x2626),
    Paso::M(0x0610_0015, 0x1e00),
    Paso::M(0x0610_0011, 0x1515),
    Paso::M(0x0610_0017, 0x0304),
    Paso::M(0x0610_0013, 0x0304),
    Paso::M(0x0610_0006, 0x0000),
    Paso::E(0x4098_1300, 0x01),
    Paso::E(0x2f5c, 0x25),
    Paso::E(0x2f03, 0x06),
    Paso::E(0x4088_0000, 0x20),
];

const RT722_AMPLIFICADOR: &[Paso] = &[
    Paso::M(0x0200_003c, 0xc215),
    Paso::M(0x0581_0000, 0x702c),
    Paso::M(0x0581_0000, 0xf02d),
    Paso::M(0x0610_0029, 0x2323),
    Paso::M(0x0610_0055, 0x0002),
    Paso::E(0x4138_8100, 0x04),
    Paso::E(0x4108_0000, 0x20),
];

const RT722_CLAVIJA_1: &[Paso] = &[
    Paso::M(0x0200_0004, 0xa081),
    Paso::M(0x0610_0046, 0xa009),
    Paso::M(0x0610_0064, 0xcf00),
    Paso::M(0x0610_0065, 0x000f),
    Paso::M(0x0610_0060, 0x1100),
    Paso::M(0x0610_0067, 0x0c12),
    Paso::M(0x0200_0009, 0x7002),
    Paso::M(0x0200_003c, 0xc215),
    Paso::M(0x0200_0067, 0x4100),
    Paso::M(0x0580_0003, 0x008d),
];

const RT722_CLAVIJA_2: &[Paso] = &[
    Paso::M(0x0610_0025, 0x2a12),
    Paso::M(0x0610_0023, 0x3429),
    Paso::M(0x0610_0024, 0x4112),
    Paso::M(0x0610_0022, 0x4040),
    Paso::M(0x0610_0076, 0x4141),
    Paso::M(0x0610_0070, 0x0101),
    Paso::E(0x2f58, 0x07),
    Paso::E(0x2f03, 0x06),
    Paso::MC(0x0200_0045, 0x0200, 0x0200),
    Paso::MC(0x0200_0063, 0x4000, 0x4000),
    Paso::M(0x0200_004a, 0x0010),
    Paso::E(0x4048_0000, 0x20),
    // Relojes de las cuatro funciones a 48 kHz.
    Paso::E(0x4048_0080, A48),
    Paso::E(0x4048_0880, A48),
    Paso::E(0x4108_1880, A48),
    Paso::E(0x4088_0f80, A48),
];

fn rt722_arranque(a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
    let revision_b = (leer16(a, 0x0200_0000).con("leer la revisión del RT722")? & 0x0f00) >> 8 == 1;
    correr(a, RT722_REINICIO)?;
    correr(a, RT722_MICROFONOS)?;
    correr(a, RT722_AMPLIFICADOR)?;
    correr(a, RT722_CLAVIJA_1)?;
    calibrar(a, e, 0x0580_0003, 0x0040)?;
    correr(a, RT722_CLAVIJA_2)?;
    if revision_b {
        correr(a, &[Paso::E(0x2f52, 0), Paso::E(0x2f54, 0), Paso::E(0x2f51, 0)])?;
    }
    Ok(())
}

pub static RT722: Tabla = Tabla {
    nombre: "RT722",
    admite: A_48K,
    carga: Some(rt722_arranque),
    clavija: Some(clavija),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 1),
            encender: &[Paso::E(0x4060_0008, 0)],
            apagar: &[Paso::E(0x4040_0289, 1), Paso::E(0x4040_028a, 1), Paso::E(0x4060_0008, 3)],
            volumen: Some(volumen(SALIDA, auriculares)),
        },
        Camino {
            def: DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 3),
            encender: &[Paso::E(0x4100_1188, 0)],
            apagar: &[Paso::E(0x4100_0309, 1), Paso::E(0x4100_030a, 1), Paso::E(0x4100_1188, 3)],
            volumen: Some(volumen(SALIDA, altavoz)),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono de la diadema", 2, 2),
            encender: &[Paso::E(0x4040_0908, 0)],
            apagar: &[Paso::E(0x4040_0789, 1), Paso::E(0x4040_078a, 1), Paso::E(0x4040_0908, 3)],
            volumen: Some(volumen(ENTRADA, diadema)),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófonos", 2, 6),
            encender: &[Paso::E(0x4080_1508, 0)],
            apagar: &[Paso::E(0x4080_0f09, 1), Paso::E(0x4080_0f0a, 1), Paso::E(0x4080_1508, 3)],
            volumen: Some(volumen(ENTRADA, digitales)),
        },
    ],
    apagado: &[Paso::E(0x4060_0008, 3), Paso::E(0x4100_1188, 3), Paso::E(0x4080_1508, 3)],
    ..BASE
};

// --- RT712, RT713, RT716 y RT717 ----------------------------------------------------------------

/// Con un reloj base de SoundWire de 24,576 MHz (registro 0x4d en 3) los
/// relojes internos necesitan este ajuste antes de lo demás.
const RT712_RELOJ: &[Paso] = &[
    Paso::M(0x0200_0065, 0x0000),
    Paso::E(0x4d, 0x03),
    Paso::Ms(21),
    Paso::E(0x4d, 0x02),
    Paso::Ms(21),
    Paso::C(0x2f3d, 0x80, 0x00),
    Paso::C(0x2f3d, 0x1f, 0x17),
    Paso::C(0x2f41, 0x10, 0x00),
    Paso::C(0x2f3a, 0x81, 0x01),
    Paso::Ms(11),
    Paso::E(0x4d, 0x03),
    Paso::Ms(11),
    Paso::C(0x2f3a, 0x81, 0x81),
    Paso::C(0x2f3d, 0x80, 0x80),
    Paso::C(0x2f3d, 0x1f, 0x00),
    Paso::C(0x2f41, 0x10, 0x10),
    Paso::Ms(11),
    Paso::M(0x0200_0065, 0x0081),
    Paso::MC(0x0200_0049, 0x0800, 0x0000),
    Paso::MC(0x0200_0049, 0xf000, 0x0000),
    Paso::M(0x0200_0065, 0x0000),
    Paso::MC(0x05f0_000c, 0xc000, 0xc000),
    Paso::MC(0x05f0_0000, 0xc000, 0xc000),
    Paso::M(0x0200_0065, 0x0081),
    Paso::E(0x4d, 0x02),
    Paso::Ms(1),
    Paso::E(0x4d, 0x03),
    Paso::Ms(1),
    Paso::M(0x0200_0065, 0x0000),
];

/// La primera revisión (VA).
const RT712_VA: &[Paso] = &[
    Paso::M(0x0200_0004, 0xaa81),
    Paso::M(0x0200_000e, 0xa1e0),
    Paso::M(0x05b0_0029, 0x0000),
    Paso::M(0x05b0_002a, 0x0000),
    Paso::M(0x05f0_0008, 0x0000),
    Paso::E(0x3201, 0x23),
    Paso::MC(0x0610_0053, 0x3000, 0x0000),
    Paso::M(0x0610_0026, 0x1112),
    Paso::M(0x0610_0023, 0x3412),
    Paso::M(0x0610_0022, 0x4040),
    Paso::MC(0x0610_000e, 0x0001, 0x0000),
    Paso::E(0x2f50, 0x00),
    Paso::E(0x2f54, 0x00),
    Paso::E(0x4058_0480, 0x01),
];

const RT712_VA_AMPLIFICADOR: &[Paso] =
    &[Paso::M(0x0610_002c, 0x2323), Paso::M(0x0610_0055, 0x0002), Paso::E(0x4138_0100, 0x04)];

const RT712_VB_MICROFONOS: &[Paso] = &[
    Paso::M(0x0610_00a6, 0x1526),
    Paso::M(0x0610_00b1, 0x0304),
    Paso::M(0x0610_00a2, 0x1f1e),
    Paso::M(0x0610_00b0, 0x0304),
    Paso::M(0x0610_0006, 0x8010),
    Paso::E(0x4098_1300, 0x01),
    Paso::M(0x0590_001e, 0x3200),
    Paso::E(0x3201, 0x23),
    Paso::E(0x4088_0000, 0x20),
    Paso::M(0x05b0_0023, 0x042a),
    Paso::M(0x0570_000c, 0x1fff),
    Paso::M(0x0200_000c, 0xec67),
    Paso::M(0x0200_0004, 0xaa81),
    Paso::M(0x0200_000e, 0xa1e0),
    Paso::M(0x05b0_0029, 0x0000),
    Paso::M(0x05b0_002a, 0x0000),
    Paso::E(0x3201, 0x23),
    Paso::M(0x0200_0009, 0x2802),
    Paso::M(0x0200_003c, 0xf215),
];

const RT712_CALIBRACION: &[Paso] =
    &[Paso::M(0x0200_0067, 0x4100), Paso::M(0x0580_0000, 0x7883), Paso::M(0x0580_0000, 0xf893)];

const RT712_TRAS_CALIBRAR: &[Paso] = &[
    Paso::M(0x0200_0067, 0x4500),
    Paso::M(0x05b0_0000, 0x040f),
    Paso::M(0x05b0_0005, 0x0000),
    Paso::M(0x0200_004a, 0x0010),
];

const RT712_VB_CLAVIJA: &[Paso] = &[
    Paso::MC(0x0610_0053, 0x3000, 0x0000),
    Paso::E(0x4058_0480, 0x01),
    Paso::M(0x0610_0072, 0x0003),
    Paso::E(0x4048_0000, 0x20),
];

const RT712_VB_AMPLIFICADOR: &[Paso] = &[
    Paso::M(0x0200_000c, 0xec63),
    Paso::M(0x0200_0037, 0xfff5),
    Paso::M(0x0610_0055, 0x0002),
    Paso::E(0x4138_0100, 0x04),
];

fn rt712_arranque(a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
    correr(a, &[Paso::MC(0x0200_001a, 0x4000, 0x4000), Paso::MC(0x0610_0008, 0x1, 0x1)])?;
    let producto = leer16(a, 0x0200_0000).con("leer la revisión del RT712")?;
    // El RT713 (6) no lleva amplificador.
    let con_amplificador = producto >> 12 != 6;
    let primera = (producto & 0x0f00) >> 8 == 0;
    if primera {
        correr(a, RT712_VA)?;
        if con_amplificador {
            correr(a, RT712_VA_AMPLIFICADOR)?;
        }
    } else {
        correr(a, &[Paso::M(0x0200_000b, 0x7778)])?;
        if a.leer(0x4d)? == 0x03 {
            correr(a, RT712_RELOJ)?;
        }
        correr(a, RT712_VB_MICROFONOS)?;
        correr(a, RT712_CALIBRACION)?;
        calibrar(a, e, 0x0580_0000, 0x8000)?;
        correr(a, RT712_TRAS_CALIBRAR)?;
        correr(a, RT712_VB_CLAVIJA)?;
        if con_amplificador {
            correr(a, RT712_VB_AMPLIFICADOR)?;
        }
        correr(a, &[Paso::E(0x4108_0000, 0x20)])?;
    }
    correr(a, &[
        Paso::M(0x0200_008a, 0x0001),
        Paso::E(0x4048_0080, A48),
        Paso::E(0x4048_0880, A48),
        Paso::E(0x4108_1880, A48),
        Paso::E(0x4088_0f80, A48),
    ])
}

const RT712_PUNTOS: &[Camino] = &[
    Camino {
        def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 1),
        encender: &[Paso::E(0x4060_0008, 0)],
        apagar: &[Paso::E(0x4040_0289, 1), Paso::E(0x4040_028a, 1), Paso::E(0x4060_0008, 3)],
        volumen: Some(volumen(SALIDA, auriculares)),
    },
    Camino {
        def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono de la diadema", 2, 4),
        encender: &[Paso::E(0x4040_0908, 0)],
        apagar: &[Paso::E(0x4040_0789, 1), Paso::E(0x4040_078a, 1), Paso::E(0x4040_0908, 3)],
        volumen: Some(volumen(ENTRADA, diadema)),
    },
    Camino {
        def: DefPunto::entrada(TipoPunto::Microfono, "Micrófonos", 2, 8),
        encender: &[Paso::E(0x4080_0888, 0)],
        apagar: &[Paso::E(0x4080_0f09, 1), Paso::E(0x4080_0f0a, 1), Paso::E(0x4080_0888, 3)],
        volumen: Some(volumen(ENTRADA, digitales)),
    },
    Camino {
        def: DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 3),
        encender: &[Paso::E(0x4100_1188, 0)],
        apagar: &[Paso::E(0x4100_0309, 1), Paso::E(0x4100_030a, 1), Paso::E(0x4100_1188, 3)],
        volumen: Some(volumen(SALIDA, altavoz)),
    },
];

pub static RT712: Tabla = Tabla {
    nombre: "RT712",
    admite: A_48K,
    carga: Some(rt712_arranque),
    clavija: Some(clavija),
    caminos: RT712_PUNTOS,
    apagado: &[Paso::E(0x4060_0008, 3), Paso::E(0x4100_1188, 3), Paso::E(0x4080_0888, 3)],
    ..BASE
};

// --- RT711-SDCA ---------------------------------------------------------------------------------

/// La primera revisión (VD0).
const RT711_VD0: &[Paso] = &[
    Paso::M(0x0200_006d, 0x0e00),
    Paso::M(0x0610_000a, 0x0008),
    Paso::E(0x2f5a, 0x01),
    Paso::M(0x0200_00b7, 0x8728),
    Paso::M(0x0200_0047, 0xa472),
    Paso::E(0x2f50, 0x02),
    Paso::MC(0x05f0_0005, 0x6000, 0x6000),
    Paso::MC(0x0200_0047, 0x000c, 0x000c),
    Paso::M(0x0610_0006, 0x0000),
    Paso::M(0x05e0_0010, 0x0050),
];

const RT711_VD1: &[Paso] = &[
    Paso::MC(0x0610_0003, 0x0300, 0x0000),
    Paso::M(0x0200_0047, 0xa43e),
    Paso::E(0x2f5a, 0x05),
    Paso::M(0x0200_006a, 0x0500),
    Paso::M(0x0200_0006, 0x6173),
    Paso::M(0x0610_0006, 0x0000),
    Paso::M(0x05e0_0010, 0x0050),
];

fn rt711_arranque(a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
    correr(a, &[Paso::MC(0x0200_001a, 0x4000, 0x4000), Paso::MC(0x0610_0008, 0x1, 0x1)])?;
    let primera = leer16(a, 0x0200_0000).con("leer la revisión del RT711")? & 0xf == 0;
    correr(a, if primera { RT711_VD0 } else { RT711_VD1 })?;
    correr(a, &[
        // La mezcla del puerto 4 y los botones fuera de la bandeja exclusiva.
        Paso::MC(0x0200_00b0, 0x1800, 0x0800),
        Paso::MC(0x0610_0036, 0x0020, 0x0000),
        // Calibración de la resistencia y de la salida de auriculares.
        Paso::MC(0x05f0_0001, 0x0010, 0x0010),
        Paso::Hasta(0x320c, 0x40, 0x40, 1100),
        Paso::MC(0x0200_006f, 0x2000, 0x2000),
        Paso::MC(0x0200_006f, 0x000f, 0x0000),
        Paso::MC(0x0580_0000, 0x0008, 0x0000),
        Paso::MC(0x0580_0000, 0x0008, 0x0008),
    ])?;
    if primera {
        correr(a, &[Paso::MC(0x0580_0000, 0x4000, 0x4000)])?;
    }
    correr(a, &[Paso::MC(0x0580_0000, 0x8000, 0x8000)])?;
    calibrar(a, e, 0x0580_0000, 0x8000)?;
    correr(a, &[
        Paso::MC(0x0200_006f, 0x0040, 0x0040),
        Paso::M(0x0200_004a, 0x201b),
        Paso::E(0x4048_0080, A48),
        Paso::E(0x4048_0880, A48),
        Paso::E(0x4088_0f80, A48),
    ])
}

pub static RT711_SDCA: Tabla = Tabla {
    nombre: "RT711-SDCA",
    admite: A_48K,
    carga: Some(rt711_arranque),
    clavija: Some(clavija),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 3),
            encender: &[Paso::E(0x4040_1408, 0)],
            apagar: &[Paso::E(0x4040_0289, 1), Paso::E(0x4040_028a, 1), Paso::E(0x4040_1408, 3)],
            volumen: Some(volumen(SALIDA, auriculares)),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono de la diadema", 2, 2),
            encender: &[Paso::E(0x4040_1488, 0)],
            apagar: &[Paso::E(0x4040_0789, 1), Paso::E(0x4040_078a, 1), Paso::E(0x4040_1488, 3)],
            volumen: Some(volumen(ENTRADA, diadema)),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófonos", 2, 4),
            encender: &[Paso::E(0x4080_1508, 0)],
            apagar: &[Paso::E(0x4080_0f09, 1), Paso::E(0x4080_0f0a, 1), Paso::E(0x4080_1508, 3)],
            volumen: Some(volumen(ENTRADA, digitales)),
        },
    ],
    apagado: &[Paso::E(0x4040_1408, 3), Paso::E(0x4040_1488, 3), Paso::E(0x4080_1508, 3)],
    ..BASE
};

// --- RT715-SDCA ---------------------------------------------------------------------------------

fn rt715_arranque(a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
    let version = leer16(a, 0x0200_0000).con("leer la revisión del RT715")? & 0xf;
    // Reloj externo.
    a.escribir(0x4080_0808, 0x01)?;
    // Las patas 4 a 6 son para el tercer y cuarto micrófono digital.
    if version == 0 {
        correr(a, &[Paso::MC(0x0200_0036, 0x54, 0x54)])?;
    } else if version == 1 {
        correr(a, &[Paso::MC(0x0200_0036, 0x55, 0x55), Paso::MC(0x0200_0037, 0x40, 0x40)])?;
    }
    correr(a, &[
        // Calibración del DFLL, los micrófonos digitales 1 y 2 a los
        // conversores 7 y 0x27, y 48 kHz.
        Paso::MC(0x0200_0044, 0x1, 0x1),
        Paso::MC(0x0610_0000, 0x00ff, 0x0023),
        Paso::E(0x4088_0080, A48),
    ])
}

pub static RT715_SDCA: Tabla = Tabla {
    nombre: "RT715-SDCA",
    admite: A_48K,
    carga: Some(rt715_arranque),
    caminos: &[Camino {
        def: DefPunto::entrada(TipoPunto::Microfono, "Micrófonos", 2, 4),
        encender: &[Paso::E(0x4080_0c08, 0)],
        apagar: &[Paso::E(0x4080_0509, 1), Paso::E(0x4080_050a, 1), Paso::E(0x4080_0c08, 3)],
        volumen: Some(volumen(ENTRADA, arreglo_715)),
    }],
    apagado: &[Paso::E(0x4080_0c08, 3)],
    ..BASE
};
