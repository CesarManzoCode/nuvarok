//! Los modelos: cómo se identifica cada uno, sus modos y sus registros. Lo que
//! no está en las tablas del fabricante (recorte, reloj según los carriles) va
//! aquí, calculado para un reloj de 19,2 MHz.

use controlador::familias::camara::OrdenBayer;

use crate::tablas::*;
use crate::{Campo, Curva, Ganancia, Modelo, Modo, Paginas, Propio, Tabla};

const TRANSMITIR: Tabla = &[(0x0100, 0x01)];
const PARAR: Tabla = &[(0x0100, 0x00)];

const fn campo(registro: u16, bytes: u8, corrimiento: u8) -> Campo {
    Campo { registro, bytes, corrimiento }
}

const fn lineal(registro: u16, uno: u32, minimo: u32, maximo: u32) -> Option<Ganancia> {
    ganancia(registro, 0, &[], Curva::Lineal(uno), minimo, maximo)
}

const fn inversa(base: u32, maximo: u32) -> Option<Ganancia> {
    ganancia(0x0204, 0, &[], Curva::Inversa(base), 0, maximo)
}

const fn ganancia(registro: u16, corrimiento: u8, otros: &'static [u16], curva: Curva, minimo: u32, maximo: u32) -> Option<Ganancia> {
    Some(Ganancia { campo: campo(registro, 2, corrimiento), otros, curva, minimo, maximo })
}

const fn modo(
    ancho: u32,
    alto: u32,
    carriles: u8,
    enlace_hz: u64,
    hts: u32,
    vts: u32,
    tasa: u64,
    tablas: &'static [Tabla],
) -> Modo {
    Modo { ancho, alto, carriles, enlace_hz, hts, vts, tasa, tablas, bits: &[] }
}

// ----- OV2740 -----

static OV2740: Modelo = Modelo {
    nombre: "OV2740",
    hids: &["INT3474"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Grbg,
    identidad: (0x300a, 3, 0x2740),
    reinicio: Some((0x0103, 10_000)),
    modos: &[modo(1932, 1092, 2, 180_000_000, 2160, 1110, 72_000_000, &[ov2740::ENLACE, ov2740::M1932])],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x3500, 3, 4),
    ganancia: lineal(0x3508, 128, 128, 1983),
    vts: campo(0x380e, 2, 0),
    margen: 8,
    minima: 4,
    paginas: None,
    propio: None,
};

// ----- OV5693 -----

/// El cuadro entero: recorte 16..2608 × 6..1950, línea de 2688.
const OV5693_ENTERO: Tabla = &[
    (0x3800, 0), (0x3801, 16), (0x3810, 0), (0x3811, 0), (0x3808, 2592 >> 8), (0x3809, 2592 & 0xff),
    (0x3804, 2608 >> 8), (0x3805, 2608 & 0xff), (0x380c, 2688 >> 8), (0x380d, 2688 & 0xff),
    (0x3802, 0), (0x3803, 6), (0x3812, 0), (0x3813, 0), (0x380a, 1944 >> 8), (0x380b, 1944 & 0xff),
    (0x3806, 1950 >> 8), (0x3807, 1950 & 0xff), (0x3814, 0x11), (0x3815, 0x11),
];

static OV5693: Modelo = Modelo {
    nombre: "OV5693",
    hids: &["INT33BE", "OVTI5693"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Bggr,
    identidad: (0x300a, 2, 0x5690),
    reinicio: Some((0x0103, 5_000)),
    modos: &[Modo {
        // Sin agrupar píxeles en ningún sentido.
        bits: &[(0x3820, 0x01, 0), (0x3821, 0x01, 0)],
        ..modo(2592, 1944, 2, 419_200_000, 2688, 2078, 167_680_000, &[ov5693::GLOBAL, OV5693_ENTERO])
    }],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x3500, 3, 4),
    ganancia: lineal(0x350a, 16, 16, 2047),
    vts: campo(0x380e, 2, 0),
    margen: 8,
    minima: 1,
    paginas: None,
    propio: None,
};

// ----- OV8865 -----

/// Parado, bomba de carga, correcciones del sensor y nivel de negro.
const OV8865_COMUN: Tabla = &[
    (0x0100, 0x00), (0x3015, 0x01), (0x5000, 0x16), (0x5001, 0x01),
    (0x4000, 0xf1), (0x400d, 16), (0x401f, 0x00), (0x4034, 63),
];
const OV8865_MIPI_2: Tabla = &[(0x3018, 0x32), (0x3022, 0x01), (0x4850, 0x10), (0x4837, 0x16)];
const OV8865_MIPI_4: Tabla =
    &[(0x3018, 0x72), (0x3022, 0x01), (0x4850, 0x10), (0x4851, 0x32), (0x4837, 0x16)];
/// 3264×2448: tamaños, sin agrupar, líneas de negro.
const OV8865_ENTERO: Tabla = &[
    (0x3808, 0x0c), (0x3809, 0xc0), (0x380c, 0x0f), (0x380d, 0x30), (0x380a, 0x09), (0x380b, 0x90),
    (0x3841, 0x3f), (0x3846, 0x48), (0x4600, 0x00), (0x4601, 16), (0x3830, 4), (0x3836, 1),
    (0x3820, 0x00), (0x3821, 0x40), (0x5901, 0x00), (0x3814, 1), (0x3815, 1), (0x382a, 1), (0x382b, 1),
    (0x4001, 0x04), (0x4028, 0), (0x4029, 2), (0x402a, 4), (0x402b, 4), (0x402c, 2), (0x402d, 2),
    (0x402e, 8), (0x402f, 2), (0x4020, 0x02), (0x4021, 0x40), (0x4022, 0x03), (0x4023, 0x3f),
    (0x4024, 0x07), (0x4025, 0xc0), (0x4026, 0x08), (0x4027, 0xbf),
];
/// 1632×1224: un píxel de cada dos en los dos sentidos.
const OV8865_MITAD: Tabla = &[
    (0x3808, 0x06), (0x3809, 0x60), (0x380c, 0x07), (0x380d, 0x83), (0x380a, 0x04), (0x380b, 0xc8),
    (0x3841, 0x3f), (0x3846, 0x88), (0x4600, 0x00), (0x4601, 116), (0x3830, 8), (0x3836, 2),
    (0x3820, 0x00), (0x3821, 0x61), (0x5901, 0x00), (0x3814, 3), (0x3815, 1), (0x382a, 3), (0x382b, 1),
    (0x4001, 0x04), (0x4028, 0), (0x4029, 2), (0x402a, 4), (0x402b, 4), (0x402c, 2), (0x402d, 2),
    (0x402e, 8), (0x402f, 2), (0x4020, 0x01), (0x4021, 0x20), (0x4022, 0x01), (0x4023, 0x9f),
    (0x4024, 0x03), (0x4025, 0xe0), (0x4026, 0x04), (0x4027, 0x5f),
];
/// El primer PLL y el reloj del sistema, para 10 bits.
const OV8865_PLL1: Tabla = &[
    (0x3031, 10), (0x030a, 0x00), (0x0300, 0x02), (0x0301, 0x00), (0x0302, 75), (0x0303, 0x00),
    (0x0304, 0x03), (0x0305, 0x01), (0x0306, 0x01), (0x3032, 0x80), (0x3106, 0x01),
];
const OV8865_PLL2_ENTERO: Tabla =
    &[(0x0312, 0x00), (0x030b, 0x05), (0x030c, 0x00), (0x030d, 75), (0x030f, 0x00), (0x030e, 0x03)];
const OV8865_PLL2_MITAD: Tabla =
    &[(0x0312, 0x01), (0x030b, 0x02), (0x030c, 0x00), (0x030d, 75), (0x030f, 0x09), (0x030e, 0x00)];
/// Fin de cuadro de MIPI, reloj de píxel, PLL sin retén y sin píxel variable.
const OV8865_BITS: &[(u16, u8, u8)] =
    &[(0x3033, 0x22, 0x20), (0x3020, 0x08, 0x00), (0x031e, 0x08, 0x08), (0x5002, 0x04, 0x00)];

const fn ov8865(carriles: u8, ancho: u32, alto: u32, hts: u32, vts: u32, tablas: &'static [Tabla]) -> Modo {
    Modo {
        bits: OV8865_BITS,
        ..modo(ancho, alto, carriles, 360_000_000, hts, vts, 72_000_000 * carriles as u64, tablas)
    }
}

static OV8865: Modelo = Modelo {
    nombre: "OV8865",
    hids: &["INT347A"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Bggr,
    identidad: (0x300a, 3, 0x008865),
    reinicio: Some((0x0103, 10_000)),
    modos: &[
        ov8865(2, 3264, 2448, 3888, 2470, &[
            ov8865::INICIO, OV8865_COMUN, OV8865_MIPI_2, OV8865_ENTERO, OV8865_PLL1, OV8865_PLL2_ENTERO, ov8865::NATIVO,
        ]),
        ov8865(4, 3264, 2448, 3888, 2470, &[
            ov8865::INICIO, OV8865_COMUN, OV8865_MIPI_4, OV8865_ENTERO, OV8865_PLL1, OV8865_PLL2_ENTERO, ov8865::NATIVO,
        ]),
        ov8865(2, 1632, 1224, 1923, 1248, &[
            ov8865::INICIO, OV8865_COMUN, OV8865_MIPI_2, OV8865_MITAD, OV8865_PLL1, OV8865_PLL2_MITAD, ov8865::BINNING,
        ]),
        ov8865(4, 1632, 1224, 1923, 1248, &[
            ov8865::INICIO, OV8865_COMUN, OV8865_MIPI_4, OV8865_MITAD, OV8865_PLL1, OV8865_PLL2_MITAD, ov8865::BINNING,
        ]),
    ],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x3500, 3, 4),
    ganancia: lineal(0x3508, 128, 128, 2048),
    vts: campo(0x380e, 2, 0),
    margen: 8,
    minima: 2,
    paginas: None,
    propio: None,
};

// ----- OV13858 -----

static OV13858: Modelo = Modelo {
    nombre: "OV13858",
    hids: &["OVTID858"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Grbg,
    identidad: (0x300a, 3, 0x00d855),
    reinicio: Some((0x0103, 1_000)),
    modos: &[
        modo(4224, 3136, 4, 540_000_000, 4488, 3214, 432_000_000, &[ov13858::ENLACE_540, ov13858::M4224]),
        modo(2112, 1568, 4, 270_000_000, 2244, 3214, 216_000_000, &[ov13858::ENLACE_270, ov13858::M2112]),
    ],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x3500, 3, 4),
    ganancia: lineal(0x3508, 128, 128, 0x07c0),
    vts: campo(0x380e, 2, 0),
    margen: 8,
    minima: 4,
    paginas: None,
    propio: None,
};

// ----- OV5670 -----

/// Dos carriles y el transmisor MIPI encendido.
const OV5670_MIPI_2: Tabla = &[(0x3018, 0x32)];

static OV5670: Modelo = Modelo {
    nombre: "OV5670",
    hids: &["INT3479"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Grbg,
    identidad: (0x300a, 3, 0x005670),
    reinicio: Some((0x0103, 1_000)),
    modos: &[
        modo(2592, 1944, 2, 422_400_000, 2724, 2056, 168_960_000, &[ov5670::ENLACE, ov5670::M2592, OV5670_MIPI_2]),
        modo(1296, 972, 2, 422_400_000, 2724, 2056, 168_960_000, &[ov5670::ENLACE, ov5670::M1296, OV5670_MIPI_2]),
    ],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x3500, 3, 4),
    ganancia: lineal(0x3508, 128, 128, 8191),
    vts: campo(0x380e, 2, 0),
    margen: 8,
    minima: 4,
    paginas: None,
    propio: None,
};

// ----- OV5675 -----

static OV5675: Modelo = Modelo {
    nombre: "OV5675",
    hids: &["OVTI5675"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Grbg,
    identidad: (0x300a, 3, 0x5675),
    reinicio: None,
    modos: &[
        modo(2592, 1944, 2, 450_000_000, 1500, 2020, 90_000_000, &[ov5675::ENLACE, ov5675::M2592]),
        modo(1296, 972, 2, 450_000_000, 1500, 2020, 90_000_000, &[ov5675::ENLACE, ov5675::M1296]),
    ],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x3500, 3, 4),
    ganancia: lineal(0x3508, 128, 128, 2047),
    vts: campo(0x380e, 2, 0),
    margen: 4,
    minima: 4,
    paginas: None,
    propio: None,
};

// ----- OV9734 -----

static OV9734: Modelo = Modelo {
    nombre: "OV9734",
    hids: &["OVTI9734"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Grbg,
    identidad: (0x300a, 2, 0x9734),
    reinicio: None,
    modos: &[modo(1296, 734, 1, 180_000_000, 1478, 802, 36_000_000, &[ov9734::ENLACE, ov9734::M1296])],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x3500, 3, 4),
    ganancia: lineal(0x350a, 16, 16, 248),
    vts: campo(0x380e, 2, 0),
    margen: 4,
    minima: 4,
    paginas: None,
    propio: None,
};

// ----- OV01A10 y su gemelo sin color, OV01A1B -----

/// 1280×800 centrado en 1296×816, línea de 1488 (el registro la dice a mitades).
const OV01A10_TAMANO: Tabla = &[
    (0x3800, 0), (0x3801, 0), (0x3802, 0), (0x3803, 0), (0x3804, 0x05), (0x3805, 0x0f),
    (0x3806, 0x03), (0x3807, 0x2f), (0x3808, 0x05), (0x3809, 0x00), (0x380a, 0x03), (0x380b, 0x20),
    (0x380c, 0x02), (0x380d, 0xe8), (0x3812, 0), (0x3813, 8), (0x3820, 0xa8),
];
/// El desplazamiento horizontal: con color, uno más para que el mosaico cuadre.
const OV01A10_COLOR: Tabla = &[(0x3810, 0), (0x3811, 9)];
const OV01A10_GRIS: Tabla = &[(0x3810, 0), (0x3811, 8)];

const fn ov01a10(nombre: &'static str, hids: &'static [&'static str], orden: OrdenBayer, modos: &'static [Modo]) -> Modelo {
    Modelo {
        nombre,
        hids,
        direccion: 2,
        valor: 1,
        orden,
        identidad: (0x300a, 3, 0x560141),
        reinicio: None,
        modos,
        transmitir: TRANSMITIR,
        parar: PARAR,
        exposicion: campo(0x3501, 2, 0),
        ganancia: lineal(0x3508, 256, 256, 0x3fff),
        vts: campo(0x380e, 2, 0),
        margen: 8,
        minima: 4,
        paginas: None,
        propio: None,
    }
}

const OV01A10_MODOS: &[Modo] = &[modo(1280, 800, 1, 400_000_000, 1488, 1792, 80_000_000, &[
    ov01a10::ENLACE, ov01a10::GLOBAL, OV01A10_TAMANO, OV01A10_COLOR,
])];
const OV01A1B_MODOS: &[Modo] = &[modo(1280, 800, 1, 400_000_000, 1488, 1792, 80_000_000, &[
    ov01a10::ENLACE, ov01a10::GLOBAL, OV01A10_TAMANO, OV01A10_GRIS,
])];

static OV01A10: Modelo = ov01a10("OV01A10", &["OVTI01A0"], OrdenBayer::Bggr, OV01A10_MODOS);
static OV01A1B: Modelo = ov01a10("OV01A1B", &["OVTI01AB"], OrdenBayer::Mono, OV01A1B_MODOS);

// ----- OV02C10 -----

static OV02C10: Modelo = Modelo {
    nombre: "OV02C10",
    hids: &["OVTI02C1"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Grbg,
    identidad: (0x300a, 3, 0x560243),
    reinicio: None,
    modos: &[
        modo(1928, 1092, 1, 400_000_000, 2280, 1164, 80_000_000, &[ov02c10::M1928, ov02c10::CARRIL1]),
        modo(1928, 1092, 2, 400_000_000, 1140, 2328, 80_000_000, &[ov02c10::M1928, ov02c10::CARRIL2]),
    ],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x3501, 2, 0),
    ganancia: ganancia(0x3508, 4, &[], Curva::Lineal(16), 16, 248),
    vts: campo(0x380e, 2, 0),
    margen: 8,
    minima: 4,
    paginas: None,
    propio: None,
};

// ----- OV02E10 -----

static OV02E10: Modelo = Modelo {
    nombre: "OV02E10",
    hids: &["OVTI02E1"],
    direccion: 1,
    valor: 1,
    orden: OrdenBayer::Grbg,
    identidad: (0x00, 4, 0x4502_5610),
    reinicio: None,
    modos: &[modo(1928, 1088, 2, 360_000_000, 534, 2244, 36_000_000, &[ov02e10::M1928])],
    transmitir: &[(0xfd, 0x00), (0xa0, 0x01), (0xfd, 0x01), (0x01, 0x02)],
    parar: &[(0xfd, 0x00), (0xa0, 0x00), (0xfd, 0x01), (0x01, 0x02)],
    exposicion: campo(0x03, 2, 0),
    ganancia: Some(Ganancia { campo: campo(0x24, 1, 0), otros: &[], curva: Curva::Lineal(16), minimo: 16, maximo: 248 }),
    vts: campo(0x35, 2, 0),
    margen: 2,
    minima: 1,
    paginas: Some(Paginas { registro: 0xfd, control: 1, retener: 0xe7 }),
    propio: None,
};

// ----- OV08X40 -----

static OV08X40: Modelo = Modelo {
    nombre: "OV08X40",
    hids: &["OVTI08F4"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Grbg,
    identidad: (0x300a, 3, 0x560858),
    reinicio: Some((0x0103, 1_000)),
    modos: &[modo(1928, 1208, 4, 400_000_000, 2400, 4444, 319_968_000, &[
        ov08x40::ENLACE_400, ov08x40::GLOBAL, ov08x40::M1928,
    ])],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x3500, 3, 0),
    ganancia: ganancia(0x3508, 1, &[], Curva::Lineal(128), 128, 0x07c0),
    vts: campo(0x380e, 2, 0),
    margen: 8,
    minima: 4,
    paginas: None,
    propio: None,
};

// ----- OV08D10 -----

static OV08D10_PROPIO: Propio = Propio {
    // Reinicio por programa.
    secuencia: &[(0xfd, 0x00, 0), (0x20, 0x0e, 3_000), (0x20, 0x0b, 0)],
    un_byte: true,
    cuadro_en_blanco: true,
    exposicion: Some((0x37, 66 * 36_000)),
    confirma_despues: true,
};

const OV08D10_MODOS: &[Modo] = &[
    modo(3280, 2460, 2, 720_000_000, 1840, 2504, 144_000_000, &[ov08d10::ENLACE_720, ov08d10::M3280]),
    modo(3264, 2448, 2, 720_000_000, 1840, 2504, 144_000_000, &[ov08d10::ENLACE_720, ov08d10::M3264]),
    modo(1632, 1224, 2, 360_000_000, 1912, 3736, 144_000_000, &[ov08d10::ENLACE_360, ov08d10::M1632]),
];

static OV08D10: Modelo = Modelo {
    nombre: "OV08D10",
    hids: &["OVTI08D1"],
    direccion: 1,
    valor: 1,
    orden: OrdenBayer::Bggr,
    identidad: (0x00, 2, 0x5608),
    reinicio: None,
    modos: OV08D10_MODOS,
    transmitir: &[(0xfd, 0x00), (0xa0, 0x01), (0xfd, 0x01)],
    parar: &[(0xfd, 0x00), (0xa0, 0x00), (0xfd, 0x01)],
    exposicion: campo(0x02, 3, 0),
    // El registro lleva la ganancia en dieciseisavos.
    ganancia: Some(Ganancia { campo: campo(0x24, 1, 0), otros: &[], curva: Curva::Lineal(16), minimo: 16, maximo: 255 }),
    vts: campo(0x05, 2, 0),
    margen: 6,
    minima: 6,
    paginas: Some(Paginas { registro: 0xfd, control: 1, retener: 0x01 }),
    propio: Some(&OV08D10_PROPIO),
};

// ----- OV7251 (infrarrojo) -----

/// Los dos PLL para un enlace de 319,2 MHz.
const OV7251_PLL: Tabla = &[
    (0x30b4, 0x01), (0x30b3, 0x85), (0x30b1, 0x04), (0x30b0, 0x0a), (0x30b5, 0x05),
    (0x3098, 0x04), (0x3099, 0x32), (0x309d, 0x00), (0x309a, 0x05), (0x309b, 0x04),
];

static OV7251: Modelo = Modelo {
    nombre: "OV7251",
    hids: &["INT347E"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Mono,
    identidad: (0x300a, 2, 0x7750),
    reinicio: None,
    modos: &[modo(640, 480, 1, 319_200_000, 928, 1724, 47_996_160, &[ov7251::GLOBAL, OV7251_PLL, ov7251::VGA30])],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x3500, 3, 4),
    ganancia: lineal(0x350a, 16, 16, 1023),
    vts: campo(0x380e, 2, 0),
    margen: 20,
    minima: 1,
    paginas: None,
    propio: None,
};

// ----- OV2680 -----

/// El multiplicador del PLL (69) y la ganancia de fábrica (250). La escala de
/// esta no está documentada: se la toma por ×1 y se sube desde ahí.
const OV2680_PLL: Tabla = &[(0x3081, 0x00), (0x3082, 69), (0x350a, 0x00), (0x350b, 250)];
const OV2680_ENTERO: Tabla = &[
    (0x370a, 0x21), (0x3800, 0), (0x3801, 8), (0x3802, 0), (0x3803, 8),
    (0x3804, 1607 >> 8), (0x3805, 1607 & 0xff), (0x3806, 1207 >> 8), (0x3807, 1207 & 0xff),
    (0x3808, 1600 >> 8), (0x3809, 1600 & 0xff), (0x380a, 1200 >> 8), (0x380b, 1200 & 0xff),
    (0x380c, 1704 >> 8), (0x380d, 1704 & 0xff), (0x3810, 0), (0x3811, 0), (0x3812, 0), (0x3813, 0),
    (0x3814, 0x11), (0x3815, 0x11), (0x3820, 0xc0), (0x3821, 0x00),
];
const OV2680_MITAD: Tabla = &[
    (0x370a, 0x23), (0x3800, 0), (0x3801, 8), (0x3802, 0), (0x3803, 8),
    (0x3804, 1607 >> 8), (0x3805, 1607 & 0xff), (0x3806, 1207 >> 8), (0x3807, 1207 & 0xff),
    (0x3808, 800 >> 8), (0x3809, 800 & 0xff), (0x380a, 600 >> 8), (0x380b, 600 & 0xff),
    (0x380c, 1704 >> 8), (0x380d, 1704 & 0xff), (0x3810, 0), (0x3811, 0), (0x3812, 0), (0x3813, 0),
    (0x3814, 0x31), (0x3815, 0x31), (0x3820, 0xc2), (0x3821, 0x01),
];

static OV2680: Modelo = Modelo {
    nombre: "OV2680",
    hids: &["OVTI2680"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Bggr,
    identidad: (0x300a, 2, 0x2680),
    reinicio: Some((0x0103, 1_000)),
    modos: &[
        modo(1600, 1200, 1, 331_200_000, 1704, 1294, 66_149_280, &[OV2680_PLL, ov2680::GLOBAL, OV2680_ENTERO]),
        modo(800, 600, 1, 331_200_000, 1704, 1294, 66_149_280, &[OV2680_PLL, ov2680::GLOBAL, OV2680_MITAD]),
    ],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x3500, 3, 4),
    ganancia: lineal(0x350a, 250, 250, 1023),
    vts: campo(0x380e, 2, 0),
    margen: 8,
    minima: 1,
    paginas: None,
    propio: None,
};

// ----- HI556 -----

static HI556: Modelo = Modelo {
    nombre: "HI556",
    hids: &["INT3537"],
    direccion: 2,
    valor: 2,
    orden: OrdenBayer::Grbg,
    identidad: (0x0f16, 2, 0x0556),
    reinicio: None,
    modos: &[
        modo(2592, 1944, 2, 437_000_000, 2816, 2068, 174_800_000, &[hi556::ENLACE, hi556::M2592]),
        modo(1296, 972, 2, 437_000_000, 2816, 2068, 174_800_000, &[hi556::ENLACE, hi556::M1296]),
    ],
    transmitir: &[(0x0a00, 0x0100)],
    parar: &[(0x0a00, 0x0000)],
    exposicion: campo(0x0074, 2, 0),
    // La digital de cada color, hasta ×8.
    ganancia: ganancia(0x0078, 0, &[0x007a, 0x007c, 0x007e], Curva::Lineal(256), 256, 2048),
    vts: campo(0x0006, 2, 0),
    margen: 2,
    minima: 6,
    paginas: None,
    propio: None,
};

// ----- Sony -----

/// Sin espejos: el mosaico queda en RGGB.
const SIN_ESPEJOS: Tabla = &[(0x0101, 0x00)];

static IMX208: Modelo = Modelo {
    nombre: "IMX208",
    hids: &["INT3478"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Rggb,
    identidad: (0x0000, 2, 0x0208),
    reinicio: None,
    modos: &[
        modo(1936, 1096, 2, 384_000_000, 2248, 1138, 153_600_000, &[imx208::PLL, imx208::M1936, SIN_ESPEJOS]),
        modo(968, 548, 2, 96_000_000, 2248, 569, 38_400_000, &[imx208::PLL, imx208::M968, SIN_ESPEJOS]),
    ],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x0202, 2, 0),
    // La digital de cada color, de ×1 a ×16 en potencias de dos.
    ganancia: ganancia(0x020e, 0, &[0x0210, 0x0212, 0x0214], Curva::Potencias, 256, 4096),
    vts: campo(0x0340, 2, 0),
    margen: 8,
    minima: 4,
    paginas: None,
    propio: None,
};

/// El reloj del enlace queda continuo.
const IMX258_RELOJ: Tabla = &[(0x4040, 0x00), (0x0101, 0x00)];

static IMX258: Modelo = Modelo {
    nombre: "IMX258",
    hids: &["SONY258A"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Rggb,
    identidad: (0x0016, 2, 0x0258),
    reinicio: Some((0x0103, 12_000)),
    modos: &[
        modo(4208, 3120, 2, 633_600_000, 5352, 3152, 506_880_000, &[
            imx258::ENLACE_1267_2, imx258::COMUN, imx258::VARIANTE, IMX258_RELOJ, imx258::M4208,
        ]),
        modo(4208, 3120, 4, 633_600_000, 5352, 3152, 506_880_000, &[
            imx258::ENLACE_1267_4, imx258::COMUN, imx258::VARIANTE, IMX258_RELOJ, imx258::M4208,
        ]),
        modo(2104, 1560, 2, 320_000_000, 5352, 1592, 128_000_000, &[
            imx258::ENLACE_640_2, imx258::COMUN, imx258::VARIANTE, IMX258_RELOJ, imx258::M2104,
        ]),
        modo(2104, 1560, 4, 320_000_000, 5352, 1592, 256_000_000, &[
            imx258::ENLACE_640_4, imx258::COMUN, imx258::VARIANTE, IMX258_RELOJ, imx258::M2104,
        ]),
    ],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x0202, 2, 0),
    ganancia: inversa(512, 480),
    vts: campo(0x0340, 2, 0),
    margen: 10,
    minima: 4,
    paginas: None,
    propio: None,
};

/// Ganancia digital global.
const IMX319_GLOBAL: Tabla = &[(0x3ff9, 0x01), (0x0101, 0x00)];

static IMX319: Modelo = Modelo {
    nombre: "IMX319",
    hids: &["SONY319A"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Rggb,
    identidad: (0x0016, 2, 0x0319),
    reinicio: None,
    modos: &[
        modo(3280, 2464, 4, 482_400_000, 3968, 3242, 385_920_000, &[imx319::GLOBAL, imx319::M3280, IMX319_GLOBAL]),
        modo(1640, 1232, 4, 482_400_000, 3968, 3242, 385_920_000, &[imx319::GLOBAL, imx319::M1640, IMX319_GLOBAL]),
    ],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x0202, 2, 0),
    // La digital global, en 8.8.
    ganancia: ganancia(0x020e, 0, &[], Curva::Lineal(256), 256, 4095),
    vts: campo(0x0340, 2, 0),
    margen: 18,
    minima: 1,
    paginas: None,
    propio: None,
};

/// El reloj de entrada, la ganancia digital global y sin espejos.
const IMX355_COMUN: Tabla = &[(0x0136, 0x13), (0x0137, 0x33), (0x3070, 0x01), (0x0101, 0x00)];
/// PLL de salida, carriles y tasa de bits anunciada.
const IMX355_CARRILES_2: Tabla = &[
    (0x030d, 2), (0x030e, 0), (0x030f, 92), (0x0303, 2), (0x0114, 1), (0x0820, 0x06), (0x0821, 0xe6),
];
const IMX355_CARRILES_4: Tabla = &[
    (0x030d, 2), (0x030e, 0), (0x030f, 75), (0x0303, 1), (0x0114, 3), (0x0820, 0x0b), (0x0821, 0x40),
];
/// Todo el sensor, sin agrupar.
const IMX355_ENTERO: Tabla = &[
    (0x0344, 0), (0x0345, 0), (0x0346, 0), (0x0347, 0), (0x0348, 0x0c), (0x0349, 0xcf),
    (0x034a, 0x09), (0x034b, 0x9f), (0x034c, 0x0c), (0x034d, 0xd0), (0x034e, 0x09), (0x034f, 0xa0),
    (0x0900, 0x00), (0x0901, 0x11), (0x0902, 0x00), (0x0342, 0x0e), (0x0343, 0x58),
];
/// Todo el sensor agrupado de dos en dos.
const IMX355_MITAD: Tabla = &[
    (0x0344, 0), (0x0345, 0), (0x0346, 0), (0x0347, 0), (0x0348, 0x0c), (0x0349, 0xcf),
    (0x034a, 0x09), (0x034b, 0x9f), (0x034c, 0x06), (0x034d, 0x68), (0x034e, 0x04), (0x034f, 0xd0),
    (0x0900, 0x01), (0x0901, 0x22), (0x0902, 0x00), (0x0342, 0x07), (0x0343, 0x2c),
];

static IMX355: Modelo = Modelo {
    nombre: "IMX355",
    hids: &["SONY355A"],
    direccion: 2,
    valor: 1,
    orden: OrdenBayer::Rggb,
    identidad: (0x0016, 2, 0x0355),
    reinicio: None,
    modos: &[
        modo(3280, 2464, 2, 441_600_000, 3672, 2615, 176_640_000, &[
            imx355::GLOBAL, imx355::M3280, IMX355_ENTERO, IMX355_COMUN, IMX355_CARRILES_2,
        ]),
        modo(3280, 2464, 4, 360_000_000, 3672, 2615, 288_000_000, &[
            imx355::GLOBAL, imx355::M3280, IMX355_ENTERO, IMX355_COMUN, IMX355_CARRILES_4,
        ]),
        modo(1640, 1232, 2, 441_600_000, 1836, 1306, 176_640_000, &[
            imx355::GLOBAL, imx355::M1640, IMX355_MITAD, IMX355_COMUN, IMX355_CARRILES_2,
        ]),
        modo(1640, 1232, 4, 360_000_000, 1836, 1306, 288_000_000, &[
            imx355::GLOBAL, imx355::M1640, IMX355_MITAD, IMX355_COMUN, IMX355_CARRILES_4,
        ]),
    ],
    transmitir: TRANSMITIR,
    parar: PARAR,
    exposicion: campo(0x0202, 2, 0),
    ganancia: inversa(1024, 960),
    vts: campo(0x0340, 2, 0),
    margen: 10,
    minima: 1,
    paginas: None,
    propio: None,
};

/// Todos los que se saben gobernar.
pub static MODELOS: &[&Modelo] = &[
    &OV2740, &OV5693, &OV8865, &OV13858, &OV5670, &OV5675, &OV9734, &OV01A10, &OV01A1B, &OV02C10,
    &OV02E10, &OV08D10, &OV08X40, &OV7251, &OV2680, &HI556, &IMX208, &IMX258, &IMX319, &IMX355,
];

/// El modelo de un identificador de ACPI.
pub fn por_hid(hid: &str) -> Option<&'static Modelo> {
    MODELOS.iter().copied().find(|m| m.hids.iter().any(|h| h.eq_ignore_ascii_case(hid)))
}
