//! Los registros de cada generación de Winbond y Nuvoton (el byte alto es el
//! banco).

pub struct Modelo {
    pub nombre: &'static str,
    /// Tensiones: registro, escala (mV = valor × escala / 100).
    pub tensiones: &'static [(u16, u16)],
    /// Temperaturas: registro del valor y registro que dice de dónde sale.
    pub temperaturas: &'static [(u16, u16)],
    /// Los nombres de las fuentes de temperatura.
    pub fuentes: &'static [&'static str],
    pub giros: &'static [u16],
    pub formato: Giro,
    pub mandos: &'static [Mando],
    pub vigilante: Option<Perro>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Giro {
    /// Cuenta de 8 bits con divisor repartido en varios registros.
    Cuenta8,
    /// Cuenta de 13 bits.
    Cuenta13,
    /// Cuenta de 16 bits, con divisor.
    Cuenta16,
    /// Ya en revoluciones por minuto.
    Rpm,
}

/// Cómo se manda un ventilador.
#[derive(Clone, Copy)]
pub struct Mando {
    pub escribir: u16,
    pub leer: u16,
    /// Registro de modo, y los bits que valen 0 en manual.
    pub modo: u16,
    pub mascara: u8,
}

/// Registros del vigilante en el dispositivo lógico 8.
#[derive(Clone, Copy)]
pub struct Perro {
    pub plazo: u8,
    pub control: u8,
    pub estado: u8,
}

const PERRO: Perro = Perro { plazo: 0xf6, control: 0xf5, estado: 0xf7 };
const PERRO_697: Perro = Perro { plazo: 0xf4, control: 0xf3, estado: 0xf7 };
const PERRO_610X: Perro = Perro { plazo: 0xf1, control: 0xf0, estado: 0xf2 };

const fn mando(escribir: u16, leer: u16, modo: u16, mascara: u8) -> Mando {
    Mando { escribir, leer, modo, mascara }
}

// --- Fuentes de temperatura ----------------------------------------------------------------------

const F_WINBOND: &[&str] = &["", "SYSTIN", "CPUTIN", "AUXTIN", "AMDTSI", "PECI 1", "PECI 2", "PECI 3", "PECI 4"];
const F_6775: &[&str] = &[
    "", "SYSTIN", "CPUTIN", "AUXTIN", "AMD SB-TSI", "PECI 0", "PECI 1", "PECI 2", "PECI 3", "PECI 4", "PECI 5", "PECI 6", "PECI 7",
    "PCH CPU máx.", "PCH chip", "PCH CPU", "PCH MCH", "PCH DIMM0", "PCH DIMM1", "PCH DIMM2", "PCH DIMM3",
];
const F_6776: &[&str] = &[
    "", "SYSTIN", "CPUTIN", "AUXTIN", "SMBUS 0", "SMBUS 1", "SMBUS 2", "SMBUS 3", "SMBUS 4", "SMBUS 5", "SMBUS 6", "SMBUS 7",
    "PECI 0", "PECI 1", "PCH CPU máx.", "PCH chip", "PCH CPU", "PCH MCH", "PCH DIMM0", "PCH DIMM1", "PCH DIMM2", "PCH DIMM3",
];
const F_6779: &[&str] = &[
    "", "SYSTIN", "CPUTIN", "AUXTIN0", "AUXTIN1", "AUXTIN2", "AUXTIN3", "", "SMBUS 0", "SMBUS 1", "SMBUS 2", "SMBUS 3", "SMBUS 4",
    "SMBUS 5", "SMBUS 6", "SMBUS 7", "PECI 0", "PECI 1", "PCH CPU máx.", "PCH chip", "PCH CPU", "PCH MCH", "PCH DIMM0",
    "PCH DIMM1", "PCH DIMM2", "PCH DIMM3",
];
const F_6798: &[&str] = &[
    "", "SYSTIN", "CPUTIN", "AUXTIN0", "AUXTIN1", "AUXTIN2", "AUXTIN3", "AUXTIN4", "SMBUS 0", "SMBUS 1", "virtual", "virtual", "",
    "", "", "", "PECI 0", "PECI 1", "PCH CPU máx.", "PCH chip", "PCH CPU", "PCH MCH", "DIMM 0.0", "DIMM 0.1", "DIMM 1.0",
    "DIMM 1.1", "byte 0", "byte 1", "PECI 0 cal.", "PECI 1 cal.", "", "virtual",
];

// --- Tensiones ------------------------------------------------------------------------------------

/// Winbond 627HF: 16 mV por paso en todas.
const V_HF: &[(u16, u16)] =
    &[(0x20, 1600), (0x21, 1600), (0x22, 1600), (0x23, 1600), (0x24, 1600), (0x25, 1600), (0x26, 1600), (0x27, 1600), (0x28, 1600)];
const V_EHF: &[(u16, u16)] = &[
    (0x20, 800), (0x21, 800), (0x22, 1600), (0x23, 1600), (0x24, 800), (0x25, 800), (0x26, 800), (0x550, 1600), (0x551, 1600),
    (0x552, 800),
];
/// El 627UHG no tiene la séptima y escala distinto.
const V_UHG: &[(u16, u16)] =
    &[(0x20, 800), (0x21, 800), (0x22, 3328), (0x23, 3424), (0x24, 800), (0x25, 800), (0x550, 3328), (0x551, 3400)];
const V_6106: &[(u16, u16)] = &[
    (0x00, 800), (0x01, 800), (0x02, 1600), (0x03, 1600), (0x04, 800), (0x05, 800), (0x07, 800), (0x08, 1600), (0x09, 1600),
];
const V_6126: &[(u16, u16)] = &[
    (0x00, 800), (0x01, 800), (0x02, 1600), (0x03, 1600), (0x04, 800), (0x05, 800), (0x06, 1600), (0x07, 1600), (0x08, 1600),
    (0x09, 800),
];
const V_6775: &[(u16, u16)] = &[
    (0x20, 800), (0x21, 800), (0x22, 1600), (0x23, 1600), (0x24, 800), (0x25, 800), (0x26, 800), (0x550, 1600), (0x551, 1600),
];
const V_6779: &[(u16, u16)] = &[
    (0x480, 800), (0x481, 800), (0x482, 1600), (0x483, 1600), (0x484, 800), (0x485, 800), (0x486, 800), (0x487, 1600),
    (0x488, 1600), (0x489, 800), (0x48a, 800), (0x48b, 800), (0x48c, 800), (0x48d, 800), (0x48e, 800),
];
const V_6798: &[(u16, u16)] = &[
    (0x480, 800), (0x481, 800), (0x482, 1600), (0x483, 1600), (0x484, 800), (0x485, 800), (0x486, 800), (0x487, 1600),
    (0x488, 1600), (0x489, 1600), (0x48a, 1600), (0x48b, 1600), (0x48c, 800), (0x48d, 800), (0x48e, 800), (0x48f, 800),
    (0x470, 1600), (0x471, 800),
];

// --- Temperaturas ---------------------------------------------------------------------------------

/// Las Winbond no dicen la fuente: 0 es «el número del sensor».
const T_WINBOND: &[(u16, u16)] = &[(0x27, 0), (0x150, 0), (0x250, 0)];
const T_6106: &[(u16, u16)] =
    &[(0x10, 0xb0), (0x11, 0xb1), (0x12, 0xb2), (0x13, 0xb3), (0x14, 0xb4), (0x15, 0xb5), (0x18, 0x110), (0x19, 0x120), (0x1a, 0x130)];
const T_6775: &[(u16, u16)] = &[
    (0x27, 0x621), (0x150, 0x622), (0x250, 0x623), (0x62b, 0x624), (0x62c, 0x625), (0x62d, 0x626), (0x73, 0x100), (0x75, 0x200),
    (0x77, 0x300),
];
const T_6779: &[(u16, u16)] =
    &[(0x27, 0x621), (0x150, 0x622), (0x73, 0x100), (0x75, 0x200), (0x77, 0x300), (0x79, 0x800), (0x7b, 0x900)];
const T_6798: &[(u16, u16)] = &[
    (0x27, 0x621), (0x150, 0x622), (0x670, 0xc26), (0x672, 0xc27), (0x674, 0xc28), (0x676, 0xc29), (0x678, 0xc2a), (0x67a, 0xc2b),
    (0x73, 0x100), (0x75, 0x200), (0x77, 0x300), (0x79, 0x800), (0x7b, 0x900), (0x7d, 0xa00),
];

// --- Ventiladores ---------------------------------------------------------------------------------

/// Winbond EHF y parientes: el modo son dos bits del registro, 0 en manual.
const M_EHF: [Mando; 4] = [
    mando(0x01, 0x01, 0x04, 0x0c),
    mando(0x03, 0x03, 0x04, 0x30),
    mando(0x11, 0x11, 0x12, 0x06),
    mando(0x61, 0x61, 0x62, 0x30),
];
const M_6106: [Mando; 5] = [
    mando(0x119, 0x4a, 0x113, 0xf0),
    mando(0x129, 0x4b, 0x123, 0xf0),
    mando(0x139, 0x4c, 0x133, 0xf0),
    mando(0x199, 0xd8, 0x193, 0xf0),
    mando(0x1a9, 0xd9, 0x1a3, 0xf0),
];
const M_6775: [Mando; 7] = [
    mando(0x109, 0x01, 0x102, 0xf0),
    mando(0x209, 0x03, 0x202, 0xf0),
    mando(0x309, 0x11, 0x302, 0xf0),
    mando(0x809, 0x13, 0x802, 0xf0),
    mando(0x909, 0x15, 0x902, 0xf0),
    mando(0xa09, 0xa09, 0xa02, 0xf0),
    mando(0xb09, 0xb09, 0xb02, 0xf0),
];

const G_EHF: [u16; 5] = [0x28, 0x29, 0x2a, 0x3f, 0x553];
const G_6116: [u16; 5] = [0x20, 0x22, 0x24, 0x26, 0x28];
const G_6775: [u16; 5] = [0x630, 0x632, 0x634, 0x636, 0x638];
const G_6779: [u16; 7] = [0x4c0, 0x4c2, 0x4c4, 0x4c6, 0x4c8, 0x4ca, 0x4ce];

const fn parte<T>(t: &[T], n: usize) -> &[T] {
    t.split_at(n).0
}

macro_rules! winbond {
    ($nombre:literal, $v:expr, $giros:expr, $mandos:expr, $perro:expr) => {
        Modelo {
            nombre: $nombre,
            tensiones: $v,
            temperaturas: T_WINBOND,
            fuentes: F_WINBOND,
            giros: parte(&G_EHF, $giros),
            formato: Giro::Cuenta8,
            mandos: parte(&M_EHF, $mandos),
            vigilante: Some($perro),
        }
    };
}

macro_rules! nuvoton {
    ($nombre:literal, $v:expr, $t:expr, $f:expr, $giros:expr, $formato:ident, $mandos:expr, $perro:expr) => {
        Modelo { nombre: $nombre, tensiones: $v, temperaturas: $t, fuentes: $f, giros: $giros, formato: Giro::$formato, mandos: $mandos, vigilante: Some($perro) }
    };
}

/// El modelo de un identificador de chip.
pub fn de(id: u16) -> Option<Modelo> {
    // Los antiguos se distinguen por el byte alto; el bajo es la revisión.
    match id >> 8 {
        // Sus PWM son otros registros y no tienen modo: solo se leen.
        0x52 => return Some(winbond!("W83627HF", V_HF, 3, 0, PERRO)),
        0x82 => return Some(winbond!("W83627THF", parte(V_HF, 7), 3, 3, PERRO)),
        0x60 => return Some(winbond!("W83697HF", V_HF, 2, 2, PERRO_697)),
        0x70 => return Some(winbond!("W83637HF", parte(V_HF, 7), 3, 3, PERRO)),
        0x85 => return Some(winbond!("W83687THF", parte(V_HF, 7), 3, 3, PERRO)),
        _ => {}
    }
    match id & 0xfff0 {
        0x8850 | 0x8860 => return Some(winbond!("W83627EHF/EHG", V_EHF, 5, 4, PERRO)),
        0xa020 => return Some(winbond!("W83627DHG", parte(V_EHF, 9), 5, 4, PERRO)),
        0xb070 => return Some(winbond!("W83627DHG-P", parte(V_EHF, 9), 5, 4, PERRO)),
        0xa230 => return Some(winbond!("W83627UHG", V_UHG, 2, 2, PERRO)),
        0xa510 => return Some(winbond!("W83667HG", parte(V_EHF, 9), 5, 3, PERRO)),
        0xb350 => return Some(winbond!("W83667HG-B", parte(V_EHF, 9), 5, 3, PERRO)),
        _ => {}
    }
    Some(match id & 0xfff8 {
        0xc450 => nuvoton!("NCT6102D/6106D", V_6106, T_6106, F_6776, parte(&G_6116, 3), Cuenta13, parte(&M_6106, 3), PERRO_610X),
        0xd280 if id == 0xd283 || id == 0xd284 => {
            nuvoton!("NCT6126D", V_6126, T_6106, F_6776, &G_6116, Cuenta13, &M_6106, PERRO_610X)
        }
        0xd280 => nuvoton!("NCT6112D/6116D", V_6106, T_6106, F_6776, &G_6116, Cuenta13, &M_6106, PERRO_610X),
        0xd2a0 => nuvoton!("NCT6122D", V_6126, T_6106, F_6776, &G_6116, Cuenta13, &M_6106, PERRO_610X),
        0xb470 => nuvoton!("NCT6775F", V_6775, T_6775, F_6775, &G_6775, Cuenta16, parte(&M_6775, 3), PERRO),
        0xc330 => nuvoton!("NCT6776D/F", V_6775, T_6775, F_6776, &G_6775, Cuenta13, parte(&M_6775, 3), PERRO),
        0xc560 => nuvoton!("NCT6779D", V_6779, T_6779, F_6779, parte(&G_6779, 5), Rpm, parte(&M_6775, 5), PERRO),
        0xc800 => nuvoton!("NCT6791D", V_6779, T_6779, F_6779, parte(&G_6779, 6), Rpm, parte(&M_6775, 6), PERRO),
        0xc910 => nuvoton!("NCT6792D", V_6779, T_6779, F_6779, parte(&G_6779, 6), Rpm, parte(&M_6775, 6), PERRO),
        0xd120 => nuvoton!("NCT6793D", V_6779, T_6779, F_6779, parte(&G_6779, 6), Rpm, parte(&M_6775, 6), PERRO),
        0xd350 => nuvoton!("NCT6795D", V_6779, T_6779, F_6779, parte(&G_6779, 6), Rpm, parte(&M_6775, 6), PERRO),
        0xd420 => nuvoton!("NCT6796D", V_6779, T_6779, F_6779, &G_6779, Rpm, &M_6775, PERRO),
        0xd450 => nuvoton!("NCT6797D", V_6779, T_6779, F_6779, &G_6779, Rpm, &M_6775, PERRO),
        0xd428 => nuvoton!("NCT6798D/5585D", parte(V_6798, 15), T_6798, F_6798, &G_6779, Rpm, &M_6775, PERRO),
        0xd800 => nuvoton!("NCT6796D-S/6799D", V_6798, T_6798, F_6798, &G_6779, Rpm, &M_6775, PERRO),
        _ => return None,
    })
}

/// Los que tienen el acceso al monitor bloqueable (registro 0x28 de la
/// configuración).
pub fn con_candado(id: u16) -> bool {
    matches!(id & 0xfff8, 0xc800 | 0xc910 | 0xd120 | 0xd350 | 0xd420 | 0xd450 | 0xd428 | 0xd800)
}
