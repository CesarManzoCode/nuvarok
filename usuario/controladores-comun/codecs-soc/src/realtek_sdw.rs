//! Realtek en SoundWire: los amplificadores RT1308, RT1316 y RT1318 y los
//! códecs que hablan con verbos HD Audio, RT700, RT711 y RT715 (también RT714).

use controlador::familias::sonido::TipoPunto;
use controlador::{Con, Fallo};

use crate::acceso::Acceso;
use crate::chip::{A_48K, Clavija, DefPunto, Entorno, Escala};
use crate::tabla::{BASE, Camino, Paso, Tabla, Volumen, correr, verbo};

// --- RT1308 -------------------------------------------------------------------------------------

/// Los ajustes analógicos dependen de la revisión del chip (registro 0xc710).
fn rt1308_revision(a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
    let c = a.leer(0xc710).con("leer la revisión del RT1308")? == 2;
    a.escribir(0xc311, if c { 0x7f } else { 0x4f })?;
    a.escribir(0xc300, if c { 0x09 } else { 0x0b })?;
    a.escribir(0xcf01, 0x01)
}

const RT1308_INICIO: &[(u32, u32)] = &[
    (0xc000, 0x00), (0xc103, 0xc0), (0xc030, 0x17), (0xc031, 0x81), (0xc032, 0x26), (0xc040, 0x80), (0xc041, 0x80),
    (0xc042, 0x06), (0xc052, 0x0a), (0xc080, 0x0a), (0xc060, 0x02), (0xc061, 0x75), (0xc062, 0x05), (0xc171, 0x07),
    (0xc173, 0x0d), (0xc900, 0x5a), (0xc1a0, 0x84), (0xc1a1, 0x01), (0xc360, 0x78), (0xc361, 0x87), (0xc0a1, 0x71),
    (0xc210, 0x00), (0xc070, 0x00), (0xc100, 0xd7), (0xc101, 0xd7),
];

pub static RT1308: Tabla = Tabla {
    nombre: "RT1308",
    amplificador: true,
    arranque: &[Paso::T(RT1308_INICIO)],
    carga: Some(rt1308_revision),
    caminos: &[Camino {
        def: DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 1),
        // Encender, y aplicar la calibración de los eFuses.
        encender: &[
            Paso::Ms(30),
            Paso::C(0xc360, 0x3, 0x3),
            Paso::Ms(40),
            Paso::E(0xc7f0, 0x04),
            Paso::E(0xc7f1, 0xfe),
            Paso::Ms(100),
            Paso::E(0xc7f0, 0x44),
            Paso::Ms(20),
            Paso::E(0xc240, 0x10),
        ],
        apagar: &[Paso::C(0xc360, 0x3, 0), Paso::Ms(150)],
        volumen: None,
    }],
    ..BASE
};

// --- RT1316 y RT1318 (SDCA) ---------------------------------------------------------------------

/// Silencio de los dos canales de la unidad de ganancia 21 (función 4).
const FU21_L: u32 = 0x4100_0189;
const FU21_R: u32 = 0x4100_018a;
const PDE22: u32 = 0x4100_1988;
const PDE23: u32 = 0x4100_1888;
const PDE24: u32 = 0x4100_1a08;
const PDE27: u32 = 0x4100_1908;

const fn mudo_fu21() -> Volumen {
    Volumen {
        campos: &[],
        escala: Escala { cero: 0, minimo: 0, paso: 0 },
        mudo: &[Paso::E(FU21_L, 1), Paso::E(FU21_R, 1)],
        suena: &[Paso::E(FU21_L, 0), Paso::E(FU21_R, 0)],
        escribir: None,
    }
}

const RT1316_INICIO: &[(u32, u32)] = &[
    (0xc710, 0x17), (0xc711, 0x80), (0xc712, 0x26), (0xc713, 0x06), (0xc714, 0x80), (0xc715, 0x06), (0xc702, 0x0a),
    (0xc703, 0x0a), (0xc001, 0x45), (0xc003, 0x00), (0xc004, 0x11), (0xc005, 0x00), (0xc006, 0x00), (0xc106, 0x00),
    (0xc007, 0x11), (0xc008, 0x11), (0xc009, 0x00), (0x2f0a, 0x00), (0xd101, 0xf0), (0xd103, 0x9b), (0x2f36, 0x8e),
    (0x3206, 0x80), (0x3211, 0x0b), (0x3216, 0x06), (0xc614, 0x20), (0xc615, 0x0a), (0xc616, 0x02), (0xc617, 0x00),
    (0xc60b, 0x10), (0xc60e, 0x05), (0xc102, 0x00), (0xc090, 0xb0), (0xc00f, 0x01), (0xc09c, 0x7b), (0xc602, 0x07),
    (0xc603, 0x07), (0xc0a3, 0x71), (0xc00b, 0x30), (0xc093, 0x80), (0xc09d, 0x80), (0xc0b0, 0x77), (0xc010, 0xa5),
    (0xc050, 0x83), (0x2f55, 0x03), (0x3217, 0xb5), (0x3202, 0x02), (0x41001208, 0x00), (0x2232, 0x80),
    (0xc0b0, 0x77), (0xc011, 0x00), (0xc020, 0x00), (0xc023, 0x00), (0x3101, 0x00), (0x3004, 0xa0), (0x3005, 0xb1),
    (0xc007, 0x11), (0xc008, 0x11), (0xc009, 0x00), (0xc022, 0xd6), (0xc025, 0xd6), (0xd001, 0x03), (0xd002, 0xbf),
    (0xd003, 0x03), (0xd004, 0xbf),
];

const RT1318_INICIO: &[(u32, u32)] = &[
    (0xc001, 0x43), (0xc003, 0xa2), (0xc004, 0x44), (0xc005, 0x44), (0xc006, 0x33), (0xc007, 0x64), (0xc320, 0x20),
    (0xf203, 0x18), (0xf211, 0x00), (0xf212, 0x26), (0xf20d, 0x17), (0xf214, 0x06), (0xf20e, 0x00), (0xf223, 0x7f),
    (0xf224, 0xdb), (0xf225, 0xee), (0xf226, 0x3f), (0xf227, 0x0f), (0xf21a, 0x78), (0xf242, 0x3c), (0xc321, 0x0b),
    (0xc200, 0xd8), (0xc201, 0x27), (0xc202, 0x0f), (0xf800, 0x20), (0xdf00, 0x10), (0xdf5f, 0x01), (0xdf60, 0xa7),
    (0xc400, 0x0e), (0xc401, 0x43), (0xc402, 0xe0), (0xc403, 0x00), (0xc404, 0x4c), (0xc407, 0x02), (0xc408, 0x3f),
    (0xc300, 0x01), (0xc206, 0x78), (0xc203, 0x84), (0xc120, 0xc0), (0xc121, 0x03), (0xe000, 0x88), (0xc321, 0x09),
    (0xc322, 0x01), (0xe706, 0x0f), (0xe707, 0x30), (0xe806, 0x0f), (0xe807, 0x30), (0xed00, 0xb0), (0xce04, 0x02),
    (0xce05, 0x63), (0xce06, 0x68), (0xce07, 0x07), (0xcf04, 0x02), (0xcf05, 0x63), (0xcf06, 0x68), (0xcf07, 0x07),
    (0xce60, 0xe3), (0xc130, 0x51), (0xf102, 0x00), (0xf103, 0x00), (0xf104, 0xf5), (0xf105, 0x06), (0xf109, 0x9b),
    (0xf10a, 0x0b), (0xf10b, 0x4c), (0xf10b, 0x5c), (0xf102, 0x00), (0xf103, 0x00), (0xf104, 0xf5), (0xf105, 0x0b),
    (0xf109, 0x03), (0xf10a, 0x0b), (0xf10b, 0x4c), (0xf10b, 0x5c), (0xf102, 0x00), (0xf103, 0x00), (0xf104, 0xf5),
    (0xf105, 0x0c), (0xf109, 0x7f), (0xf10a, 0x0b), (0xf10b, 0x4c), (0xf10b, 0x5c), (0xe604, 0x00), (0xdb00, 0x0c),
    (0xdd00, 0x0c), (0xdc19, 0x00), (0xdc1a, 0xff), (0xdc1b, 0xff), (0xdc1c, 0xff), (0xdc1d, 0x00), (0xdc1e, 0x00),
    (0xdc1f, 0x00), (0xdc20, 0xff), (0xde19, 0x00), (0xde1a, 0xff), (0xde1b, 0xff), (0xde1c, 0xff), (0xde1d, 0x00),
    (0xde1e, 0x00), (0xde1f, 0x00), (0xde20, 0xff), (0xdb32, 0x00), (0xdd32, 0x00), (0xdb33, 0x0a), (0xdd33, 0x0a),
    (0xdb34, 0x1a), (0xdd34, 0x1a), (0xdb17, 0xef), (0xdd17, 0xef), (0xdba7, 0x00), (0xdba8, 0x64), (0xdda7, 0x00),
    (0xdda8, 0x64), (0xdb19, 0x40), (0xdd19, 0x40), (0xdb00, 0x4c), (0xdb01, 0x79), (0xdd01, 0x79), (0xdb04, 0x05),
    (0xdb05, 0x03), (0xdd04, 0x05), (0xdd05, 0x03), (0xdbbb, 0x09), (0xdbbc, 0x30), (0xdbbd, 0xf0), (0xdbbe, 0xf1),
    (0xddbb, 0x09), (0xddbc, 0x30), (0xddbd, 0xf0), (0xddbe, 0xf1), (0xdb01, 0x79), (0xdd01, 0x79), (0xdc52, 0xef),
    (0xde52, 0xef), (0x2f55, 0x22),
];

pub static RT1316: Tabla = Tabla {
    nombre: "RT1316",
    amplificador: true,
    arranque: &[Paso::E(0xc000, 0x02), Paso::T(RT1316_INICIO)],
    caminos: &[Camino {
        def: DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 1),
        encender: &[Paso::E(PDE24, 0), Paso::E(PDE23, 0), Paso::E(PDE27, 0), Paso::E(PDE22, 0)],
        apagar: &[
            Paso::E(FU21_L, 1),
            Paso::E(FU21_R, 1),
            Paso::E(PDE23, 3),
            Paso::E(PDE27, 3),
            Paso::E(PDE22, 3),
            Paso::E(PDE24, 3),
        ],
        volumen: Some(mudo_fu21()),
    }],
    ..BASE
};

/// Índice de la frecuencia del reloj de la función (48 kHz).
const RT1318_FRECUENCIA: u32 = 0x4108_1080;

pub static RT1318: Tabla = Tabla {
    nombre: "RT1318",
    amplificador: true,
    admite: A_48K,
    arranque: &[Paso::T(RT1318_INICIO), Paso::E(RT1318_FRECUENCIA, 0x09)],
    caminos: &[Camino {
        def: DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 1),
        encender: &[Paso::E(PDE23, 0)],
        apagar: &[Paso::E(FU21_L, 1), Paso::E(FU21_R, 1), Paso::E(PDE23, 3)],
        volumen: Some(mudo_fu21()),
    }],
    ..BASE
};

// --- RT700, RT711 y RT715: verbos HD Audio por SoundWire -----------------------------------------

/// Energía del grupo de audio (verbo `SET_POWER_STATE` del nodo 1).
const ENERGIA: u32 = 0x3501;
/// Amplificadores: salida (bit 15) o entrada (14), los dos canales (13 y 12).
const SALIDA: u16 = 0xb000;
const ENTRADA: u16 = 0x7000;
const MUDO: u16 = 1 << 7;

/// Ganancia de un conversor o de un pin: 0,75 dB por paso.
const DAC: Escala = Escala { cero: 0x57, minimo: 0, paso: 75 };
const ADC: Escala = Escala { cero: 0x17, minimo: 0, paso: 75 };

fn ganancia(a: &Acceso, nodo: u32, lados: u16, crudo: u32, silencio: bool) -> Result<(), Fallo> {
    verbo(a, 0x7300 | nodo, lados | (crudo.min(0x7f) as u16) | if silencio { MUDO } else { 0 })
}

fn dac2(a: &Acceso, v: u32, s: bool) -> Result<(), Fallo> {
    ganancia(a, 0x02, SALIDA, v, s)
}
fn dac3(a: &Acceso, v: u32, s: bool) -> Result<(), Fallo> {
    ganancia(a, 0x03, SALIDA, v, s)
}
fn adc7(a: &Acceso, v: u32, s: bool) -> Result<(), Fallo> {
    ganancia(a, 0x07, ENTRADA, v, s)
}
fn adc8(a: &Acceso, v: u32, s: bool) -> Result<(), Fallo> {
    ganancia(a, 0x08, ENTRADA, v, s)
}
fn adc9(a: &Acceso, v: u32, s: bool) -> Result<(), Fallo> {
    ganancia(a, 0x09, ENTRADA, v, s)
}

const fn verbos(escala: Escala, escribir: fn(&Acceso, u32, bool) -> Result<(), Fallo>) -> Volumen {
    Volumen { campos: &[], escala, mudo: &[], suena: &[], escribir: Some(escribir) }
}

/// Lee la respuesta de un verbo: se escribe la orden y la devuelven los
/// registros 0x2012 a 0x2015.
fn leer_verbo(a: &Acceso, registro: u32) -> Result<u32, Fallo> {
    a.escribir(registro, 0)?;
    let mut v = 0;
    for r in 0x2012..=0x2015 {
        v = (v << 8) | (a.leer(r)? & 0xff);
    }
    Ok(v)
}

/// Presencia por los pines de auriculares (0x21) y de micrófono (0x19).
fn clavija(a: &Acceso) -> Result<Clavija, Fallo> {
    Ok(Clavija {
        auriculares: leer_verbo(a, 0xb921)? & (1 << 31) != 0,
        microfono: leer_verbo(a, 0xb919)? & (1 << 31) != 0,
    })
}

/// Restablecer la función y los ajustes comunes a RT700 y RT711.
const AJUSTES_JACK: [Paso; 4] = [
    Paso::I(0x20, 0x4a, 0x201b),
    Paso::I(0x20, 0x45, 0x5089),
    Paso::I(0x20, 0x6b, 0x5064),
    Paso::I(0x20, 0x48, 0xd249),
];

const RT711_CONFIG: &[(u32, u32)] = &[
    (0x4f12, 0x91), (0x4e12, 0xd6), (0x4d12, 0x11), (0x4c12, 0x20), (0x4f13, 0x91), (0x4e13, 0xd6), (0x4d13, 0x11),
    (0x4c13, 0x21), (0x4c21, 0xf0), (0x4d21, 0x11), (0x4e21, 0x11), (0x4f21, 0x01),
];

pub static RT711: Tabla = Tabla {
    nombre: "RT711",
    arranque: &[
        Paso::E(0xff01, 0),
        Paso::E(ENERGIA, 0),
        // Pines: micrófono de la diadema, auriculares y digitales.
        Paso::E(0x3719, 0x25),
        Paso::E(0x3721, 0xc0),
        Paso::E(0x3712, 0x20),
        Paso::E(0x3713, 0x20),
        Paso::E(0x371a, 0x20),
        Paso::E(0x371b, 0x20),
        Paso::V(0x7321, 0xa080),
        Paso::V(0x7321, 0x9080),
        Paso::V(0x7308, 0x6080),
        Paso::V(0x7308, 0x5080),
        Paso::V(0x7309, 0x6080),
        Paso::V(0x7309, 0x5080),
        Paso::T(RT711_CONFIG),
        Paso::I(0x20, 0x91, 0x0154),
        AJUSTES_JACK[0],
        AJUSTES_JACK[1],
        AJUSTES_JACK[2],
        AJUSTES_JACK[3],
        Paso::E(ENERGIA, 3),
    ],
    clavija: Some(clavija),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 3),
            // Flujo 1 al conversor 3 y el amplificador de la clavija abierto.
            encender: &[Paso::E(ENERGIA, 0), Paso::E(0x3603, 0x10), Paso::V(0x7321, 0xb000)],
            apagar: &[Paso::V(0x7321, 0xb080), Paso::Ms(50), Paso::E(0x3603, 0)],
            volumen: Some(verbos(DAC, dac3)),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono de la diadema", 2, 4),
            encender: &[Paso::E(ENERGIA, 0), Paso::E(0x3123, 0), Paso::E(0x3608, 0x10)],
            apagar: &[Paso::E(0x3608, 0)],
            volumen: Some(verbos(ADC, adc8)),
        },
    ],
    apagado: &[Paso::E(ENERGIA, 3)],
    ..BASE
};

const RT700_CONFIG: &[(u32, u32)] = &[
    (0x4f12, 0x91), (0x4e12, 0xd6), (0x4d12, 0x11), (0x4c12, 0x20), (0x4f13, 0x91), (0x4e13, 0xd6), (0x4d13, 0x11),
    (0x4c13, 0x21), (0x4f19, 0x02), (0x4e19, 0xa1), (0x4d19, 0x90), (0x4c19, 0x80), (0x371b, 0x40),
];

pub static RT700: Tabla = Tabla {
    nombre: "RT700",
    arranque: &[
        Paso::E(0xff01, 0),
        Paso::E(0x7520, 0x1a),
        Paso::V(0x7420, 0xc003),
        Paso::E(ENERGIA, 0),
        Paso::E(0x3721, 0x40),
        Paso::E(0x3714, 0x40),
        // EAPD del altavoz.
        Paso::E(0x3c14, 0x02),
        Paso::E(0x3712, 0x20),
        Paso::E(0x3713, 0x20),
        Paso::E(0x3719, 0x20),
        Paso::T(RT700_CONFIG),
        Paso::V(0x731b, 0x00b0),
        AJUSTES_JACK[0],
        AJUSTES_JACK[1],
        AJUSTES_JACK[2],
        AJUSTES_JACK[3],
        Paso::E(ENERGIA, 3),
    ],
    clavija: Some(clavija),
    caminos: &[
        Camino {
            def: DefPunto::salida(TipoPunto::Auriculares, "Auriculares", 2, 1),
            encender: &[Paso::E(ENERGIA, 0), Paso::E(0x3121, 0), Paso::E(0x3602, 0x10), Paso::V(0x7321, 0xb000)],
            apagar: &[Paso::V(0x7321, 0xb080)],
            volumen: Some(verbos(DAC, dac2)),
        },
        Camino {
            def: DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 1),
            encender: &[Paso::E(ENERGIA, 0), Paso::E(0x3602, 0x10), Paso::V(0x7314, 0xb000)],
            apagar: &[Paso::V(0x7314, 0xb080)],
            volumen: Some(verbos(DAC, dac2)),
        },
        Camino {
            def: DefPunto::entrada(TipoPunto::Microfono, "Micrófono de la diadema", 2, 2),
            encender: &[Paso::E(ENERGIA, 0), Paso::E(0x3122, 0), Paso::E(0x3609, 0x10)],
            apagar: &[Paso::E(0x3609, 0)],
            volumen: Some(verbos(ADC, adc9)),
        },
    ],
    apagado: &[Paso::E(ENERGIA, 3)],
    ..BASE
};

/// Configuración de los cuatro micrófonos digitales.
const RT715_CONFIG: &[(u32, u32)] = &[
    (0x4c12, 0xd0), (0x4d12, 0x11), (0x4e12, 0xa1), (0x4f12, 0x81), (0x4c13, 0xd1), (0x4d13, 0x11), (0x4e13, 0xa1),
    (0x4f13, 0x81), (0x4c1d, 0xd0), (0x4d1d, 0x11), (0x4e1d, 0xa1), (0x4f1d, 0x81), (0x4c29, 0xd1), (0x4d29, 0x11),
    (0x4e29, 0xa1), (0x4f29, 0x81),
];

fn rt715_reinicio(a: &Acceso, _e: &mut Entorno) -> Result<(), Fallo> {
    correr(a, &[Paso::E(0xff01, 0), Paso::Ms(10), Paso::T(RT715_CONFIG), Paso::E(ENERGIA, 3)])
}

pub static RT715: Tabla = Tabla {
    nombre: "RT715",
    arranque: &[
        Paso::V(0x7308, 0xb080),
        Paso::V(0x7309, 0xb080),
        Paso::V(0x7307, 0xb080),
        Paso::V(0x7327, 0xb080),
        Paso::E(0x3712, 0x20),
        Paso::E(0x3713, 0x20),
        Paso::E(0x371d, 0x20),
        Paso::E(0x3729, 0x20),
        Paso::E(0x3608, 0x10),
        Paso::E(0x3609, 0x10),
        Paso::E(0x3607, 0x10),
        Paso::E(0x3627, 0x10),
    ],
    carga: Some(rt715_reinicio),
    caminos: &[Camino {
        def: DefPunto::entrada(TipoPunto::Microfono, "Micrófonos", 2, 4),
        // Los conversores 7 y 0x27 toman los digitales 1 y 2.
        encender: &[Paso::E(ENERGIA, 0), Paso::E(0x3124, 2), Paso::E(0x3125, 3)],
        apagar: &[Paso::E(ENERGIA, 3)],
        volumen: Some(verbos(ADC, adc7)),
    }],
    apagado: &[Paso::E(ENERGIA, 3)],
    ..BASE
};
