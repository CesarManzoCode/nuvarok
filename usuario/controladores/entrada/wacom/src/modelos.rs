//! Los modelos de Wacom con informes propios: medidas, presión y lo que tiene
//! cada uno, por su número de producto.

/// Cómo vienen sus informes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Formato {
    Penpartner,
    Pl,
    Ptu,
    Dtu,
    Dtus,
    Graphire,
    Intuos,
    Bamboo,
    Tpc,
    /// La superficie de dedos aparte de las Cintiq 24HD y 27QHD.
    Toque24,
    Toque27,
}

/// Cómo vienen las teclas, aros y tiras de la tableta.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pad {
    Sin,
    G4,
    Mo,
    /// Intuos3 y Cintiq de su época: teclas y dos tiras.
    Tiras,
    Intuos4,
    Intuos5,
    Dtk,
    Cintiq13,
    Cintiq24,
    Cintiq27,
    Hibrido,
    Companion,
    Ux2,
    Hd22,
}

impl Pad {
    /// Teclas que no cuentan entre las numeradas.
    pub fn teclas_aparte(self) -> usize {
        match self {
            Pad::Cintiq24 | Pad::Cintiq27 | Pad::Hd22 => 3,
            Pad::Mo => 4,
            Pad::G4 => 2,
            _ => 0,
        }
    }

    /// Los ejes del aro o de las tiras, y su máximo.
    pub fn ejes(self) -> (&'static [u16], i32) {
        use controlador::familias::entrada::eje;
        match self {
            Pad::Tiras | Pad::Ux2 | Pad::Hd22 => (&[eje::RX, eje::RY], 12),
            Pad::Intuos4 | Pad::Intuos5 | Pad::Mo => (&[eje::DIAL], 127),
            Pad::Cintiq24 => (&[eje::DIAL, eje::DESLIZADOR], 127),
            _ => (&[], 0),
        }
    }
}

/// El lápiz no da número de herramienta aparte: Intuos de primera generación.
pub const VIEJA: u16 = 1 << 0;
/// Solo valen los paquetes con el bit de listo.
pub const LISTO: u16 = 1 << 1;
pub const SIN_INCLINACION: u16 = 1 << 2;
/// Se dibuja sobre la pantalla.
pub const EN_PANTALLA: u16 = 1 << 3;
/// Las teclas izquierda y atrás van cruzadas.
pub const BOTONES_HT: u16 = 1 << 4;
/// Hay que pasar el toque a su modo de varios dedos.
pub const MODO_TPC: u16 = 1 << 5;
pub const SIN_TAMANO: u16 = 1 << 6;

pub struct Modelo {
    pub nombre: &'static str,
    pub formato: Formato,
    pub pad: Pad,
    pub x_max: i32,
    pub y_max: i32,
    pub presion: i32,
    /// Líneas por milímetro.
    pub resolucion: i32,
    /// Izquierda, arriba, derecha y abajo que no son superficie.
    pub margen: (i32, i32, i32, i32),
    pub teclas: u8,
    pub dedos: u8,
    marcas: u16,
}

impl Modelo {
    pub fn marca(&self, m: u16) -> bool {
        self.marcas & m != 0
    }
}

#[allow(clippy::too_many_arguments)]
const fn m(
    nombre: &'static str,
    formato: Formato,
    pad: Pad,
    (x_max, y_max, presion): (i32, i32, i32),
    resolucion: i32,
    margen: (i32, i32, i32, i32),
    teclas: u8,
    dedos: u8,
    marcas: u16,
) -> Modelo {
    Modelo { nombre, formato, pad, x_max, y_max, presion, resolucion, margen, teclas, dedos, marcas }
}

pub static MODELOS: [Modelo; 144] = [
    m("Penpartner", Formato::Penpartner, Pad::Sin, (5040, 3780, 255), 40, (0, 0, 0, 0), 0, 0, 0),
    m("Graphire", Formato::Graphire, Pad::Sin, (10206, 7422, 511), 80, (0, 0, 0, 0), 0, 0, 0),
    m("Graphire2 4x5", Formato::Graphire, Pad::Sin, (10206, 7422, 511), 80, (0, 0, 0, 0), 0, 0, 0),
    m("Graphire2 5x7", Formato::Graphire, Pad::Sin, (13918, 10206, 511), 80, (0, 0, 0, 0), 0, 0, 0),
    m("Graphire3", Formato::Graphire, Pad::Sin, (10208, 7424, 511), 80, (0, 0, 0, 0), 0, 0, 0),
    m("Graphire3 6x8", Formato::Graphire, Pad::Sin, (16704, 12064, 511), 80, (0, 0, 0, 0), 0, 0, 0),
    m("Graphire4 4x5", Formato::Graphire, Pad::G4, (10208, 7424, 511), 80, (0, 0, 0, 0), 0, 0, 0),
    m("Graphire4 6x8", Formato::Graphire, Pad::G4, (16704, 12064, 511), 80, (0, 0, 0, 0), 0, 0, 0),
    m("BambooFun 4x5", Formato::Graphire, Pad::Mo, (14760, 9225, 511), 100, (0, 0, 0, 0), 0, 0, 0),
    m("BambooFun 6x8", Formato::Graphire, Pad::Mo, (21648, 13530, 511), 100, (0, 0, 0, 0), 0, 0, 0),
    m("Bamboo1 Medium", Formato::Graphire, Pad::Sin, (16704, 12064, 511), 80, (0, 0, 0, 0), 0, 0, 0),
    m("Volito", Formato::Graphire, Pad::Sin, (5104, 3712, 511), 50, (0, 0, 0, 0), 0, 0, 0),
    m("PenStation2", Formato::Graphire, Pad::Sin, (3250, 2320, 255), 50, (0, 0, 0, 0), 0, 0, 0),
    m("Volito2 4x5", Formato::Graphire, Pad::Sin, (5104, 3712, 511), 50, (0, 0, 0, 0), 0, 0, 0),
    m("Volito2 2x3", Formato::Graphire, Pad::Sin, (3248, 2320, 511), 50, (0, 0, 0, 0), 0, 0, 0),
    m("PenPartner2", Formato::Graphire, Pad::Sin, (3250, 2320, 511), 50, (0, 0, 0, 0), 0, 0, 0),
    m("Bamboo", Formato::Graphire, Pad::Mo, (14760, 9225, 511), 100, (0, 0, 0, 0), 0, 0, 0),
    m("Bamboo1", Formato::Graphire, Pad::Sin, (5104, 3712, 511), 40, (0, 0, 0, 0), 0, 0, 0),
    m("Bamboo1 4x6", Formato::Graphire, Pad::Sin, (14760, 9225, 1023), 100, (0, 0, 0, 0), 0, 0, 0),
    m("Bamboo1 5x8", Formato::Graphire, Pad::Sin, (21648, 13530, 1023), 100, (0, 0, 0, 0), 0, 0, 0),
    m("Intuos 4x5", Formato::Intuos, Pad::Sin, (12700, 10600, 1023), 100, (0, 0, 0, 0), 0, 0, VIEJA),
    m("Intuos 6x8", Formato::Intuos, Pad::Sin, (20320, 16240, 1023), 100, (0, 0, 0, 0), 0, 0, VIEJA),
    m("Intuos 9x12", Formato::Intuos, Pad::Sin, (30480, 24060, 1023), 100, (0, 0, 0, 0), 0, 0, VIEJA),
    m("Intuos 12x12", Formato::Intuos, Pad::Sin, (30480, 31680, 1023), 100, (0, 0, 0, 0), 0, 0, VIEJA),
    m("Intuos 12x18", Formato::Intuos, Pad::Sin, (45720, 31680, 1023), 100, (0, 0, 0, 0), 0, 0, VIEJA),
    m("PL400", Formato::Pl, Pad::Sin, (5408, 4056, 255), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("PL500", Formato::Pl, Pad::Sin, (6144, 4608, 255), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("PL600", Formato::Pl, Pad::Sin, (6126, 4604, 255), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("PL600SX", Formato::Pl, Pad::Sin, (6260, 5016, 255), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("PL550", Formato::Pl, Pad::Sin, (6144, 4608, 511), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("PL800", Formato::Pl, Pad::Sin, (7220, 5780, 511), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("PL700", Formato::Pl, Pad::Sin, (6758, 5406, 511), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("PL510", Formato::Pl, Pad::Sin, (6282, 4762, 511), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("DTU710", Formato::Pl, Pad::Sin, (34080, 27660, 511), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("DTF521", Formato::Pl, Pad::Sin, (6282, 4762, 511), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("DTF720", Formato::Pl, Pad::Sin, (6858, 5506, 511), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("DTF720a", Formato::Pl, Pad::Sin, (6858, 5506, 511), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("Cintiq Partner", Formato::Ptu, Pad::Sin, (20480, 15360, 511), 20, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("Intuos2 4x5", Formato::Intuos, Pad::Sin, (12700, 10600, 1023), 100, (0, 0, 0, 0), 0, 0, VIEJA),
    m("Intuos2 6x8", Formato::Intuos, Pad::Sin, (20320, 16240, 1023), 100, (0, 0, 0, 0), 0, 0, VIEJA),
    m("Intuos2 9x12", Formato::Intuos, Pad::Sin, (30480, 24060, 1023), 100, (0, 0, 0, 0), 0, 0, VIEJA),
    m("Intuos2 12x12", Formato::Intuos, Pad::Sin, (30480, 31680, 1023), 100, (0, 0, 0, 0), 0, 0, VIEJA),
    m("Intuos2 12x18", Formato::Intuos, Pad::Sin, (45720, 31680, 1023), 100, (0, 0, 0, 0), 0, 0, VIEJA),
    m("Intuos3 4x5", Formato::Intuos, Pad::Tiras, (25400, 20320, 1023), 200, (0, 0, 0, 0), 4, 0, 0),
    m("Intuos3 6x8", Formato::Intuos, Pad::Tiras, (40640, 30480, 1023), 200, (0, 0, 0, 0), 8, 0, 0),
    m("Intuos3 9x12", Formato::Intuos, Pad::Tiras, (60960, 45720, 1023), 200, (0, 0, 0, 0), 8, 0, 0),
    m("Intuos3 12x12", Formato::Intuos, Pad::Tiras, (60960, 60960, 1023), 200, (0, 0, 0, 0), 8, 0, 0),
    m("Intuos3 12x19", Formato::Intuos, Pad::Tiras, (97536, 60960, 1023), 200, (0, 0, 0, 0), 8, 0, 0),
    m("Intuos3 6x11", Formato::Intuos, Pad::Tiras, (54204, 31750, 1023), 200, (0, 0, 0, 0), 8, 0, 0),
    m("Intuos3 4x6", Formato::Intuos, Pad::Tiras, (31496, 19685, 1023), 200, (0, 0, 0, 0), 4, 0, 0),
    m("Intuos4 4x6", Formato::Intuos, Pad::Intuos4, (31496, 19685, 2047), 200, (0, 0, 0, 0), 7, 0, 0),
    m("Intuos4 6x9", Formato::Intuos, Pad::Intuos4, (44704, 27940, 2047), 200, (0, 0, 0, 0), 9, 0, 0),
    m("Intuos4 8x13", Formato::Intuos, Pad::Intuos4, (65024, 40640, 2047), 200, (0, 0, 0, 0), 9, 0, 0),
    m("Intuos4 12x19", Formato::Intuos, Pad::Intuos4, (97536, 60960, 2047), 200, (0, 0, 0, 0), 9, 0, 0),
    m("Intuos4 WL", Formato::Intuos, Pad::Intuos4, (40640, 25400, 2047), 200, (0, 0, 0, 0), 9, 0, 0),
    m("Intuos4 WL", Formato::Intuos, Pad::Intuos4, (40640, 25400, 2047), 200, (0, 0, 0, 0), 9, 0, 0),
    m("Intuos5 touch S", Formato::Intuos, Pad::Intuos5, (31496, 19685, 2047), 200, (0, 0, 0, 0), 7, 16, 0),
    m("Intuos5 touch M", Formato::Intuos, Pad::Intuos5, (44704, 27940, 2047), 200, (0, 0, 0, 0), 9, 16, 0),
    m("Intuos5 touch L", Formato::Intuos, Pad::Intuos5, (65024, 40640, 2047), 200, (0, 0, 0, 0), 9, 16, 0),
    m("Intuos5 S", Formato::Intuos, Pad::Intuos5, (31496, 19685, 2047), 200, (0, 0, 0, 0), 7, 0, 0),
    m("Intuos5 M", Formato::Intuos, Pad::Intuos5, (44704, 27940, 2047), 200, (0, 0, 0, 0), 9, 0, 0),
    m("Intuos Pro S", Formato::Intuos, Pad::Intuos5, (31496, 19685, 2047), 200, (0, 0, 0, 0), 7, 16, 0),
    m("Intuos Pro M", Formato::Intuos, Pad::Intuos5, (44704, 27940, 2047), 200, (0, 0, 0, 0), 9, 16, 0),
    m("Intuos Pro L", Formato::Intuos, Pad::Intuos5, (65024, 40640, 2047), 200, (0, 0, 0, 0), 9, 16, 0),
    m("Cintiq 24HD", Formato::Intuos, Pad::Cintiq24, (104480, 65600, 2047), 200, (400, 400, 400, 400), 16, 0, EN_PANTALLA),
    m("Cintiq 24HD touch", Formato::Intuos, Pad::Cintiq24, (104480, 65600, 2047), 200, (400, 400, 400, 400), 16, 0, EN_PANTALLA),
    m("Cintiq 24HD touch", Formato::Toque24, Pad::Sin, (0, 0, 0), 0, (0, 0, 0, 0), 0, 10, EN_PANTALLA),
    m("Cintiq 27QHD", Formato::Intuos, Pad::Cintiq27, (120140, 67920, 2047), 200, (400, 400, 400, 400), 0, 0, EN_PANTALLA),
    m("Cintiq 27QHD touch", Formato::Intuos, Pad::Cintiq27, (120140, 67920, 2047), 200, (400, 400, 400, 400), 0, 0, EN_PANTALLA),
    m("Cintiq 27QHD touch", Formato::Toque27, Pad::Sin, (0, 0, 0), 0, (0, 0, 0, 0), 0, 10, EN_PANTALLA),
    m("Cintiq 21UX", Formato::Intuos, Pad::Tiras, (87200, 65600, 1023), 200, (0, 0, 0, 0), 8, 0, LISTO | EN_PANTALLA),
    m("Cintiq 20WSX", Formato::Intuos, Pad::Tiras, (86680, 54180, 1023), 200, (0, 0, 0, 0), 10, 0, EN_PANTALLA),
    m("Cintiq 12WX", Formato::Intuos, Pad::Tiras, (53020, 33440, 1023), 200, (0, 0, 0, 0), 10, 0, EN_PANTALLA),
    m("Cintiq 13HD", Formato::Intuos, Pad::Cintiq13, (59552, 33848, 1023), 200, (400, 400, 400, 400), 9, 0, EN_PANTALLA),
    m("Cintiq 13HD touch", Formato::Intuos, Pad::Cintiq13, (59552, 33848, 2047), 200, (400, 400, 400, 400), 9, 0, EN_PANTALLA),
    m("Cintiq 13HD touch", Formato::Toque24, Pad::Sin, (0, 0, 0), 0, (0, 0, 0, 0), 0, 10, EN_PANTALLA),
    m("DTU1931", Formato::Pl, Pad::Sin, (37832, 30305, 511), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("DTU2231", Formato::Dtu, Pad::Sin, (47864, 27011, 511), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("DTU1631", Formato::Dtu, Pad::Sin, (34623, 19553, 511), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("DTU1031", Formato::Dtus, Pad::Sin, (22096, 13960, 511), 100, (200, 200, 200, 200), 4, 0, EN_PANTALLA),
    m("DTU1031X", Formato::Dtus, Pad::Sin, (22672, 12928, 511), 100, (200, 200, 200, 200), 0, 0, EN_PANTALLA),
    m("DTU1141", Formato::Dtus, Pad::Sin, (23672, 13403, 1023), 100, (200, 200, 200, 200), 4, 0, EN_PANTALLA),
    m("DTK2241", Formato::Intuos, Pad::Dtk, (95840, 54260, 2047), 200, (400, 400, 400, 400), 6, 0, EN_PANTALLA),
    m("Cintiq 21UX2", Formato::Intuos, Pad::Ux2, (87200, 65600, 2047), 200, (400, 400, 400, 400), 18, 0, EN_PANTALLA),
    m("Cintiq 22HD", Formato::Intuos, Pad::Hd22, (95840, 54260, 2047), 200, (400, 400, 400, 400), 18, 0, EN_PANTALLA),
    m("Cintiq 22HDT", Formato::Intuos, Pad::Hd22, (95840, 54260, 2047), 200, (400, 400, 400, 400), 18, 0, EN_PANTALLA),
    m("Cintiq 22HDT", Formato::Toque24, Pad::Sin, (0, 0, 0), 0, (0, 0, 0, 0), 0, 10, EN_PANTALLA),
    m("ISDv4 90", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("ISDv4 93", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 1, EN_PANTALLA),
    m("ISDv4 97", Formato::Tpc, Pad::Sin, (26202, 16325, 511), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("ISDv4 9A", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 1, EN_PANTALLA),
    m("ISDv4 9F", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 1, EN_PANTALLA),
    m("ISDv4 E2", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 2, EN_PANTALLA | MODO_TPC),
    m("ISDv4 E3", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 2, EN_PANTALLA | MODO_TPC),
    m("ISDv4 E5", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA | MODO_TPC),
    m("ISDv4 E6", Formato::Tpc, Pad::Sin, (27760, 15694, 255), 100, (0, 0, 0, 0), 0, 2, EN_PANTALLA | MODO_TPC),
    m("ISDv4 EC", Formato::Tpc, Pad::Sin, (25710, 14500, 255), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("ISDv4 ED", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 1, EN_PANTALLA | MODO_TPC),
    m("ISDv4 EF", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("ISDv4 100", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA | MODO_TPC | SIN_TAMANO),
    m("ISDv4 101", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA | MODO_TPC | SIN_TAMANO),
    m("ISDv4 10D", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA | MODO_TPC | SIN_TAMANO),
    m("ISDv4 10E", Formato::Tpc, Pad::Sin, (27760, 15694, 255), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA | MODO_TPC | SIN_TAMANO),
    m("ISDv4 10F", Formato::Tpc, Pad::Sin, (27760, 15694, 255), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA | MODO_TPC | SIN_TAMANO),
    m("ISDv4 116", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 1, EN_PANTALLA | MODO_TPC),
    m("ISDv4 12C", Formato::Tpc, Pad::Sin, (27848, 15752, 2047), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("ISDv4 4001", Formato::Tpc, Pad::Sin, (26202, 16325, 255), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA | MODO_TPC | SIN_TAMANO),
    m("ISDv4 4004", Formato::Tpc, Pad::Sin, (11060, 6220, 255), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA | MODO_TPC | SIN_TAMANO),
    m("ISDv4 5000", Formato::Tpc, Pad::Sin, (27848, 15752, 1023), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA | MODO_TPC | SIN_TAMANO),
    m("ISDv4 5002", Formato::Tpc, Pad::Sin, (29576, 16724, 1023), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA | MODO_TPC | SIN_TAMANO),
    m("Intuos2 6x8", Formato::Intuos, Pad::Sin, (20320, 16240, 1023), 100, (0, 0, 0, 0), 0, 0, VIEJA),
    m("Bamboo 2FG", Formato::Bamboo, Pad::Sin, (14720, 9200, 1023), 100, (0, 0, 0, 0), 0, 2, 0),
    m("Bamboo 2FG 4x5", Formato::Bamboo, Pad::Sin, (14720, 9200, 1023), 100, (0, 0, 0, 0), 0, 2, 0),
    m("Bamboo Craft", Formato::Bamboo, Pad::Sin, (14720, 9200, 1023), 100, (0, 0, 0, 0), 0, 2, 0),
    m("Bamboo 2FG 6x8", Formato::Bamboo, Pad::Sin, (21648, 13700, 1023), 100, (0, 0, 0, 0), 0, 2, 0),
    m("Bamboo Pen", Formato::Bamboo, Pad::Sin, (14720, 9200, 1023), 100, (0, 0, 0, 0), 0, 0, 0),
    m("Bamboo Pen 6x8", Formato::Bamboo, Pad::Sin, (21648, 13700, 1023), 100, (0, 0, 0, 0), 0, 0, 0),
    m("BambooPT 2FG 4x5", Formato::Bamboo, Pad::Sin, (14720, 9200, 1023), 100, (0, 0, 0, 0), 0, 2, 0),
    m("BambooPT 2FG Small", Formato::Bamboo, Pad::Sin, (14720, 9200, 1023), 100, (0, 0, 0, 0), 0, 2, 0),
    m("Bamboo Comic 2FG", Formato::Bamboo, Pad::Sin, (21648, 13700, 1023), 100, (0, 0, 0, 0), 0, 2, 0),
    m("Bamboo 2FG 4x5 SE", Formato::Bamboo, Pad::Sin, (14720, 9200, 1023), 100, (0, 0, 0, 0), 0, 2, 0),
    m("Bamboo 2FG 6x8 SE", Formato::Bamboo, Pad::Sin, (21648, 13700, 1023), 100, (0, 0, 0, 0), 0, 2, 0),
    m("Bamboo Connect", Formato::Bamboo, Pad::Sin, (14720, 9200, 1023), 100, (0, 0, 0, 0), 0, 0, 0),
    m("Bamboo 16FG 4x5", Formato::Bamboo, Pad::Sin, (14720, 9200, 1023), 100, (0, 0, 0, 0), 0, 16, 0),
    m("Bamboo 16FG 6x8", Formato::Bamboo, Pad::Sin, (21648, 13700, 1023), 100, (0, 0, 0, 0), 0, 16, 0),
    m("Bamboo One S", Formato::Bamboo, Pad::Sin, (14720, 9225, 1023), 100, (0, 0, 0, 0), 0, 0, 0),
    m("Bamboo One M", Formato::Bamboo, Pad::Sin, (21648, 13530, 1023), 100, (0, 0, 0, 0), 0, 0, 0),
    m("Intuos PT S", Formato::Bamboo, Pad::Sin, (15200, 9500, 1023), 100, (0, 0, 0, 0), 0, 16, BOTONES_HT),
    m("Intuos PT M", Formato::Bamboo, Pad::Sin, (21600, 13500, 1023), 100, (0, 0, 0, 0), 0, 16, BOTONES_HT),
    m("Intuos S", Formato::Bamboo, Pad::Sin, (15200, 9500, 1023), 100, (0, 0, 0, 0), 0, 0, BOTONES_HT),
    m("ISD-V4", Formato::Tpc, Pad::Sin, (12800, 8000, 255), 100, (0, 0, 0, 0), 0, 0, EN_PANTALLA),
    m("ISDv5 307", Formato::Intuos, Pad::Hibrido, (59552, 33848, 2047), 200, (400, 400, 400, 400), 9, 0, EN_PANTALLA),
    m("ISDv5 309", Formato::Toque24, Pad::Sin, (0, 0, 0), 0, (0, 0, 0, 0), 0, 10, EN_PANTALLA),
    m("ISDv5 30A", Formato::Intuos, Pad::Hibrido, (59552, 33848, 2047), 200, (400, 400, 400, 400), 9, 0, EN_PANTALLA),
    m("ISDv5 30C", Formato::Toque24, Pad::Sin, (0, 0, 0), 0, (0, 0, 0, 0), 0, 10, EN_PANTALLA),
    m("ISDv5 325", Formato::Intuos, Pad::Companion, (59552, 33848, 2047), 200, (400, 400, 400, 400), 11, 0, EN_PANTALLA),
    m("Intuos P M", Formato::Bamboo, Pad::Sin, (21600, 13500, 1023), 100, (0, 0, 0, 0), 0, 0, BOTONES_HT),
    m("Intuos S 2", Formato::Intuos, Pad::Sin, (15200, 9500, 2047), 100, (0, 0, 0, 0), 0, 0, SIN_INCLINACION | BOTONES_HT),
    m("Intuos PT S 2", Formato::Intuos, Pad::Sin, (15200, 9500, 2047), 100, (0, 0, 0, 0), 0, 16, SIN_INCLINACION | BOTONES_HT),
    m("Intuos P M 2", Formato::Intuos, Pad::Sin, (21600, 13500, 2047), 100, (0, 0, 0, 0), 0, 0, SIN_INCLINACION | BOTONES_HT),
    m("Intuos PT M 2", Formato::Intuos, Pad::Sin, (21600, 13500, 2047), 100, (0, 0, 0, 0), 0, 16, SIN_INCLINACION | BOTONES_HT),
    m("DTK1651", Formato::Dtus, Pad::Sin, (34816, 19759, 1023), 100, (200, 200, 200, 200), 4, 0, EN_PANTALLA),
    m("One by S", Formato::Bamboo, Pad::Sin, (15200, 9500, 2047), 100, (0, 0, 0, 0), 0, 0, 0),
    m("One by M", Formato::Bamboo, Pad::Sin, (21600, 13500, 2047), 100, (0, 0, 0, 0), 0, 0, 0),
];

/// El número de producto de cada fila de `MODELOS`: con él anuncia el receptor
/// inalámbrico qué tableta tiene enlazada.
pub static PRODUCTOS: [u16; 144] = [
    0x00, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x60,
    0x61, 0x62, 0x63, 0x64, 0x65, 0x69, 0x6a, 0x6b, 0x20, 0x21, 0x22, 0x23,
    0x24, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x37, 0x38, 0x39, 0xc4, 0xc0,
    0xc2, 0x03, 0x41, 0x42, 0x43, 0x44, 0x45, 0xb0, 0xb1, 0xb2, 0xb3, 0xb4,
    0xb5, 0xb7, 0xb8, 0xb9, 0xba, 0xbb, 0xbc, 0xbd, 0x26, 0x27, 0x28, 0x29,
    0x2a, 0x314, 0x315, 0x317, 0xf4, 0xf8, 0xf6, 0x32a, 0x32b, 0x32c, 0x3f, 0xc5,
    0xc6, 0x304, 0x333, 0x335, 0xc7, 0xce, 0xf0, 0xfb, 0x32f, 0x336, 0x57, 0xcc,
    0xfa, 0x5b, 0x5e, 0x90, 0x93, 0x97, 0x9a, 0x9f, 0xe2, 0xe3, 0xe5, 0xe6,
    0xec, 0xed, 0xef, 0x100, 0x101, 0x10d, 0x10e, 0x10f, 0x116, 0x12c, 0x4001, 0x4004,
    0x5000, 0x5002, 0x47, 0xd0, 0xd1, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8,
    0xda, 0xdb, 0xdd, 0xde, 0xdf, 0x300, 0x301, 0x302, 0x303, 0x30e, 0x6004, 0x307,
    0x309, 0x30a, 0x30c, 0x325, 0x323, 0x33b, 0x33c, 0x33d, 0x33e, 0x343, 0x37a, 0x37b,
];

pub fn por_producto(producto: u16) -> Option<&'static Modelo> {
    MODELOS.get(PRODUCTOS.iter().position(|&p| p == producto)?)
}
