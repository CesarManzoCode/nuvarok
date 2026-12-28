//! Dónde está en DCE 12 y en cada versión de DCN cada registro de DCN 2.1 que usa `v2_1`, y
//! qué campos cambiaron de bits. Datos sacados de los encabezados públicos de
//! AMD con un programa que compara nombre por nombre (I-087); aquí solo figura lo
//! que se usa. Un registro que no figura no existe en esa versión.

/// Un grupo de DCN 2.1: segmento, primera dirección, cuántas abarca una
/// instancia y paso entre instancias (0 = no se repite).
pub type Grupo = (u8, u32, u32, u32);
/// Registros seguidos que se movieron juntos: primero y último en 2.1, y
/// segmento, dirección, paso e instancias en esta versión.
pub type Tramo = (u32, u32, u8, u32, u32, u8);
/// Un registro cuyos campos no son los mismos: dirección en 2.1, bits que
/// quedaron igual, bits de esta versión que le corresponden, y los campos
/// movidos (bit en 2.1, bit aquí, ancho).
pub type Campos = (u32, u32, u32, &'static [(u8, u8, u8)]);
/// Lo que no hay en 2.1: segmento, dirección y paso. Dirección 0: no lo tiene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sitio(pub u8, pub u32, pub u32);

/// Los registros propios de cada versión.
#[derive(Clone, Copy, Debug)]
pub struct Propios {
    /// Paquetes: índice, dato, al cuadro, ya, estado y energía, seguidos.
    pub vpg: Sitio,
    /// Energía del formateador de audio.
    pub afmt_energia: Sitio,
    /// Curva de salida: control, índice, dato, control de memoria y regiones, seguidos.
    pub ogam: Sitio,
    /// Matriz de color de cada mezcla: formato, modo y seis coeficientes.
    pub matriz: Sitio,
    /// Memoria intermedia de cada tubería.
    pub det: Sitio,
    /// Memoria intermedia de lo comprimido.
    pub compbuf: Sitio,
    /// Divisores del reloj de píxel de las salidas.
    pub razon_pixel: Sitio,
    /// Cola de entrada del codificador.
    pub fifo: Sitio,
    /// Reloj y modo de la entrada del codificador; después, su encendido.
    pub fe_reloj: Sitio,
    /// Reloj y modo de la salida del codificador.
    pub be_reloj: Sitio,
    /// Qué enlace lleva cada flujo.
    pub mapa: Sitio,
    /// Relojes de las tuberías, tres bits cada una.
    pub dppclk: Sitio,
    /// Dónde se detiene la cuenta de líneas; después, por cuánto.
    pub paro_v: Sitio,
    /// Energía de cada dominio: configuración y estado.
    pub dominio: Sitio,
    /// Energía de cada compresor: configuración y estado.
    pub dominio_dsc: Sitio,
    /// Secuencia del panel.
    pub panel: Sitio,
    /// Reloj de cada compresor.
    pub dsc_dto: Sitio,
}

pub struct Tabla {
    /// Un grupo de tramos por cada grupo de `GRUPOS`.
    pub tramos: [&'static [Tramo]; GRUPOS.len()],
    pub campos: [&'static [Campos]; GRUPOS.len()],
    pub propios: Propios,
}

pub const GRUPOS: [Grupo; 20] = [
    // Relojes
    (1, 0x0, 0x140, 0x0),
    // Energía y HUBBUB
    (2, 0x80, 0x4c8, 0x0),
    // HUBP
    (2, 0x5e5, 0xdc, 0xdc),
    // DPP
    (2, 0xcc5, 0x16b, 0x16b),
    // MPCC
    (2, 0x1271, 0x1b, 0x1b),
    // Cerrojo del cursor
    (2, 0x1361, 0x5, 0x5),
    // MPC de salida
    (2, 0x1385, 0x4, 0x4),
    // OGAM
    (2, 0x13ae, 0x41, 0x41),
    // CSC de salida
    (2, 0x15b7, 0xd, 0xd),
    // OPP
    (2, 0x183c, 0x5a, 0x5a),
    // DSCRM
    (2, 0x1a64, 0x1, 0x1),
    // ODM
    (2, 0x1aca, 0x10, 0x10),
    // OTG
    (2, 0x1b2a, 0x80, 0x80),
    // I2C
    (2, 0x1e98, 0x1b, 0x0),
    // HPD
    (2, 0x1f14, 0x8, 0x8),
    // AUX
    (2, 0x1f50, 0x1c, 0x1c),
    // DIG y DP
    (2, 0x2068, 0x100, 0x100),
    // Patas
    (2, 0x2883, 0xa0, 0x0),
    // Físico
    (2, 0x2934, 0xd8, 0xd8),
    // DSC
    (2, 0x3000, 0x5c, 0x5c),
];

const T_RELOJES_200: [Tramo; 1] = [
    (0xc, 0xb6, 1, 0xc, 0x0, 1),
];
const T_GENERAL_200: [Tramo; 5] = [
    (0x80, 0x509, 2, 0x80, 0x0, 1),
    (0x50b, 0x50e, 2, 0x50b, 0x0, 1),
    (0x510, 0x513, 2, 0x510, 0x0, 1),
    (0x515, 0x518, 2, 0x515, 0x0, 1),
    (0x51a, 0x52e, 2, 0x51a, 0x0, 1),
];
const C_GENERAL_200: [Campos; 17] = [
    (0x505, 0x1ff, 0x1ff01ff, &[(12, 16, 9)]),
    (0x509, 0x3fff, 0x1fffff, &[]),
    (0x50b, 0xffff, 0x1fffff, &[]),
    (0x50c, 0xffff, 0x1fffff, &[]),
    (0x50d, 0xffff, 0x1fffff, &[]),
    (0x50e, 0x3fff, 0x1fffff, &[]),
    (0x510, 0xffff, 0x1fffff, &[]),
    (0x511, 0xffff, 0x1fffff, &[]),
    (0x512, 0xffff, 0x1fffff, &[]),
    (0x513, 0x3fff, 0x1fffff, &[]),
    (0x515, 0xffff, 0x1fffff, &[]),
    (0x516, 0xffff, 0x1fffff, &[]),
    (0x517, 0xffff, 0x1fffff, &[]),
    (0x518, 0x3fff, 0x1fffff, &[]),
    (0x51a, 0xffff, 0x1fffff, &[]),
    (0x51b, 0xffff, 0x1fffff, &[]),
    (0x51c, 0xffff, 0x1fffff, &[]),
];
const T_HUBP_200: [Tramo; 1] = [
    (0x5e5, 0x67f, 2, 0x5e5, 0xdc, 6),
];
const C_HUBP_200: [Campos; 2] = [
    (0x5f1, 0x7f1f77, 0x7f1f77, &[]),
    (0x5f2, 0x7f1f77, 0x7f1f77, &[]),
];
const T_DPP_200: [Tramo; 1] = [
    (0xcc5, 0xde0, 2, 0xcc5, 0x16b, 6),
];
const T_MPCC_200: [Tramo; 1] = [
    (0x1271, 0x127d, 2, 0x1271, 0x1b, 6),
];
const T_CERROJO_200: [Tramo; 1] = [
    (0x1361, 0x1361, 2, 0x1361, 0x5, 6),
];
const T_MPC_200: [Tramo; 1] = [
    (0x1385, 0x1388, 2, 0x1385, 0x4, 6),
];
const T_OGAM_200: [Tramo; 1] = [
    (0x13ae, 0x13eb, 2, 0x13ae, 0x41, 6),
];
const T_CSC_200: [Tramo; 1] = [
    (0x15b7, 0x15bd, 2, 0x15b7, 0xd, 6),
];
const T_OPP_200: [Tramo; 1] = [
    (0x183c, 0x188c, 2, 0x183c, 0x5a, 6),
];
const T_DSCRM_200: [Tramo; 1] = [
    (0x1a64, 0x1a64, 2, 0x1a64, 0x1, 6),
];
const T_ODM_200: [Tramo; 1] = [
    (0x1aca, 0x1ad0, 2, 0x1aca, 0x10, 6),
];
const T_OTG_200: [Tramo; 1] = [
    (0x1b2a, 0x1b97, 2, 0x1b2a, 0x80, 6),
];
const C_OTG_200: [Campos; 2] = [
    (0x1b34, 0x0, 0x0, &[]),
    (0x1b41, 0xc1017301, 0xc1017301, &[]),
];
const T_I2C_200: [Tramo; 1] = [
    (0x1e98, 0x1eb2, 2, 0x1e98, 0x0, 1),
];
const T_HPD_200: [Tramo; 1] = [
    (0x1f14, 0x1f18, 2, 0x1f14, 0x8, 6),
];
const T_AUX_200: [Tramo; 1] = [
    (0x1f50, 0x1f5a, 2, 0x1f50, 0x1c, 6),
];
const T_DIG_200: [Tramo; 2] = [
    (0x2068, 0x210e, 2, 0x2068, 0x100, 6),
    (0x2110, 0x215c, 2, 0x2110, 0x100, 6),
];
const T_PATAS_200: [Tramo; 1] = [
    (0x2883, 0x291d, 2, 0x2883, 0x0, 1),
];
const T_FISICO_200: [Tramo; 2] = [
    (0x2937, 0x2937, 2, 0x2939, 0xd8, 6),
    (0x2946, 0x2946, 2, 0x2946, 0xd8, 6),
];
const T_DSC_200: [Tramo; 1] = [
    (0x3000, 0x3025, 2, 0x3000, 0x5c, 6),
];
const T_GENERAL_300: [Tramo; 1] = [
    (0x80, 0x546, 2, 0x80, 0x0, 1),
];
const T_HUBP_300: [Tramo; 4] = [
    (0x5e5, 0x61b, 2, 0x5e5, 0xdc, 6),
    (0x62c, 0x636, 2, 0x629, 0xdc, 6),
    (0x637, 0x660, 2, 0x635, 0xdc, 6),
    (0x66c, 0x67f, 2, 0x66c, 0xdc, 6),
];
const C_HUBP_300: [Campos; 4] = [
    (0x5e5, 0x77f, 0x77f, &[]),
    (0x5e6, 0x30c7, 0x30c7, &[]),
    (0x61a, 0xf1313, 0xf1313, &[]),
    (0x62e, 0xf0ffffff, 0xf0ffffff, &[]),
];
const T_DPP_300: [Tramo; 8] = [
    (0xcc5, 0xcdd, 2, 0xcc5, 0x16b, 6),
    (0xce0, 0xce3, 2, 0xcf1, 0x16b, 6),
    (0xcea, 0xcf7, 2, 0xcf9, 0x16b, 6),
    (0xcfd, 0xd06, 2, 0xd0c, 0x16b, 6),
    (0xd1a, 0xd1a, 2, 0xd20, 0x16b, 6),
    (0xd28, 0xd2e, 2, 0xd2e, 0x16b, 6),
    (0xd63, 0xd63, 2, 0xd87, 0x16b, 6),
    (0xda1, 0xde0, 2, 0xdd1, 0x16b, 6),
];
const C_DPP_300: [Campos; 10] = [
    (0xcc5, 0x70001510, 0x70055510, &[(16, 14, 1), (18, 16, 1), (20, 18, 1)]),
    (0xccf, 0x7f, 0x7f, &[]),
    (0xcd0, 0x133111, 0x133111, &[]),
    (0xcf1, 0x3ffffff, 0x7ffffff, &[]),
    (0xcf3, 0x3ffffff, 0x7ffffff, &[]),
    (0xcf5, 0x3ffffff, 0x7ffffff, &[]),
    (0xd28, 0x3, 0x3, &[]),
    (0xd63, 0x0, 0x0, &[]),
    (0xda7, 0x3, 0x3, &[]),
    (0xde0, 0x13, 0x13, &[]),
];
const T_MPCC_300: [Tramo; 1] = [
    (0x1271, 0x127d, 3, 0x0, 0x20, 6),
];
const C_MPCC_300: [Campos; 1] = [
    (0x127d, 0x7, 0x307, &[(4, 8, 2)]),
];
const T_CERROJO_300: [Tramo; 1] = [
    (0x1361, 0x1361, 3, 0x513, 0x5, 6),
];
const T_MPC_300: [Tramo; 1] = [
    (0x1385, 0x1388, 3, 0x580, 0x4, 6),
];
const C_MPC_300: [Campos; 1] = [
    (0x1385, 0xf, 0xf, &[]),
];
const T_OGAM_300: [Tramo; 6] = [
    (0x13af, 0x13b0, 3, 0x101, 0x80, 6),
    (0x13b2, 0x13b4, 3, 0x104, 0x80, 6),
    (0x13b8, 0x13bd, 3, 0x10d, 0x80, 6),
    (0x13be, 0x13d1, 3, 0x116, 0x80, 6),
    (0x13d5, 0x13da, 3, 0x130, 0x80, 6),
    (0x13db, 0x13eb, 3, 0x139, 0x80, 6),
];
const C_OGAM_300: [Campos; 12] = [
    (0x13b8, 0x0, 0x0, &[]),
    (0x13b9, 0x0, 0xffff0000, &[(0, 16, 16)]),
    (0x13ba, 0x0, 0x0, &[]),
    (0x13bb, 0x0, 0xffff0000, &[(0, 16, 16)]),
    (0x13bc, 0x0, 0x0, &[]),
    (0x13bd, 0x0, 0xffff0000, &[(0, 16, 16)]),
    (0x13d5, 0x0, 0x0, &[]),
    (0x13d6, 0x0, 0xffff0000, &[(0, 16, 16)]),
    (0x13d7, 0x0, 0x0, &[]),
    (0x13d8, 0x0, 0xffff0000, &[(0, 16, 16)]),
    (0x13d9, 0x0, 0x0, &[]),
    (0x13da, 0x0, 0xffff0000, &[(0, 16, 16)]),
];
const T_CSC_300: [Tramo; 1] = [
    (0x15b7, 0x15bd, 3, 0x599, 0xd, 6),
];
const C_CSC_300: [Campos; 1] = [
    (0x15b7, 0x3, 0x3, &[]),
];
const C_ODM_300: [Campos; 1] = [
    (0x1acb, 0xff0d, 0xff0f, &[]),
];
const T_OTG_300: [Tramo; 2] = [
    (0x1b2a, 0x1b92, 2, 0x1b2a, 0x80, 6),
    (0x1b97, 0x1b97, 2, 0x1b9b, 0x80, 6),
];
const C_OTG_300: [Campos; 5] = [
    (0x1b2e, 0x1, 0x3, &[]),
    (0x1b38, 0x1, 0x1, &[]),
    (0x1b41, 0x17301, 0x17301, &[]),
    (0x1b90, 0x0, 0x0, &[]),
    (0x1b92, 0xc0070400, 0xc0070400, &[]),
];
const C_I2C_300: [Campos; 1] = [
    (0x1e98, 0x30070f, 0x30070f, &[]),
];
const T_DIG_300: [Tramo; 15] = [
    (0x2068, 0x206b, 2, 0x208b, 0x100, 6),
    (0x2071, 0x207b, 2, 0x2093, 0x100, 6),
    (0x207c, 0x207c, 2, 0x2075, 0x100, 6),
    (0x2086, 0x2087, 2, 0x209f, 0x100, 6),
    (0x2088, 0x2088, 2, 0x20a6, 0x100, 6),
    (0x2095, 0x2095, 2, 0x209e, 0x100, 6),
    (0x2096, 0x209b, 2, 0x20a7, 0x100, 6),
    (0x20a0, 0x20aa, 2, 0x2078, 0x100, 6),
    (0x20ab, 0x20ab, 2, 0x2074, 0x100, 6),
    (0x20ac, 0x20ac, 2, 0x2083, 0x100, 6),
    (0x20ad, 0x20ad, 2, 0x2085, 0x100, 6),
    (0x20af, 0x20b0, 2, 0x20b0, 0x100, 6),
    (0x20da, 0x20da, 2, 0x20de, 0x100, 6),
    (0x20e6, 0x20e6, 2, 0x20af, 0x100, 6),
    (0x2108, 0x215c, 2, 0x2108, 0x100, 6),
];
const C_DIG_300: [Campos; 4] = [
    (0x2078, 0x77777777, 0x77777777, &[]),
    (0x20aa, 0xc5805801, 0xc5805801, &[]),
    (0x20ab, 0x0, 0x0, &[]),
    (0x2157, 0xffff, 0xffff, &[]),
];
const C_PATAS_300: [Campos; 1] = [
    (0x2889, 0xc000ffff, 0xc000ffff, &[]),
];
const T_FISICO_300: [Tramo; 1] = [
    (0x2937, 0x2946, 2, 0x2937, 0xd8, 6),
];
const T_HUBP_301: [Tramo; 4] = [
    (0x5e5, 0x61b, 2, 0x5e5, 0xdc, 4),
    (0x62c, 0x636, 2, 0x629, 0xdc, 4),
    (0x637, 0x660, 2, 0x635, 0xdc, 4),
    (0x66c, 0x67f, 2, 0x66c, 0xdc, 4),
];
const T_DPP_301: [Tramo; 8] = [
    (0xcc5, 0xcdd, 2, 0xcc5, 0x16b, 4),
    (0xce0, 0xce3, 2, 0xcf1, 0x16b, 4),
    (0xcea, 0xcf7, 2, 0xcf9, 0x16b, 4),
    (0xcfd, 0xd06, 2, 0xd0c, 0x16b, 4),
    (0xd1a, 0xd1a, 2, 0xd20, 0x16b, 4),
    (0xd28, 0xd2e, 2, 0xd2e, 0x16b, 4),
    (0xd63, 0xd63, 2, 0xd87, 0x16b, 4),
    (0xda1, 0xde0, 2, 0xdd1, 0x16b, 4),
];
const T_MPCC_301: [Tramo; 1] = [
    (0x1271, 0x127d, 3, 0x0, 0x20, 4),
];
const T_CERROJO_301: [Tramo; 1] = [
    (0x1361, 0x1361, 3, 0x513, 0x5, 4),
];
const T_MPC_301: [Tramo; 1] = [
    (0x1385, 0x1388, 3, 0x580, 0x4, 4),
];
const T_OGAM_301: [Tramo; 6] = [
    (0x13af, 0x13b0, 3, 0x101, 0x80, 4),
    (0x13b2, 0x13b4, 3, 0x104, 0x80, 4),
    (0x13b8, 0x13bd, 3, 0x10d, 0x80, 4),
    (0x13be, 0x13d1, 3, 0x116, 0x80, 4),
    (0x13d5, 0x13da, 3, 0x130, 0x80, 4),
    (0x13db, 0x13eb, 3, 0x139, 0x80, 4),
];
const T_CSC_301: [Tramo; 1] = [
    (0x15b7, 0x15bd, 3, 0x591, 0xd, 4),
];
const T_OPP_301: [Tramo; 1] = [
    (0x183c, 0x188c, 2, 0x183c, 0x5a, 4),
];
const T_DSCRM_301: [Tramo; 1] = [
    (0x1a64, 0x1a64, 2, 0x1a64, 0x1, 3),
];
const T_ODM_301: [Tramo; 1] = [
    (0x1aca, 0x1ad0, 2, 0x1aca, 0x10, 4),
];
const T_OTG_301: [Tramo; 3] = [
    (0x1b2a, 0x1b41, 2, 0x1b2a, 0x80, 4),
    (0x1b44, 0x1b92, 2, 0x1b44, 0x80, 4),
    (0x1b97, 0x1b97, 2, 0x1b9b, 0x80, 4),
];
const T_I2C_301: [Tramo; 2] = [
    (0x1e98, 0x1ea9, 2, 0x1e98, 0x0, 1),
    (0x1eae, 0x1eb2, 2, 0x1eae, 0x0, 1),
];
const T_HPD_301: [Tramo; 1] = [
    (0x1f14, 0x1f18, 2, 0x1f14, 0x8, 4),
];
const T_AUX_301: [Tramo; 1] = [
    (0x1f50, 0x1f5a, 2, 0x1f50, 0x1c, 4),
];
const T_DIG_301: [Tramo; 15] = [
    (0x2068, 0x206b, 2, 0x208b, 0x100, 4),
    (0x2071, 0x207b, 2, 0x2093, 0x100, 4),
    (0x207c, 0x207c, 2, 0x2075, 0x100, 4),
    (0x2086, 0x2087, 2, 0x209f, 0x100, 4),
    (0x2088, 0x2088, 2, 0x20a6, 0x100, 4),
    (0x2095, 0x2095, 2, 0x209e, 0x100, 4),
    (0x2096, 0x209b, 2, 0x20a7, 0x100, 4),
    (0x20a0, 0x20aa, 2, 0x2078, 0x100, 4),
    (0x20ab, 0x20ab, 2, 0x2074, 0x100, 4),
    (0x20ac, 0x20ac, 2, 0x2083, 0x100, 4),
    (0x20ad, 0x20ad, 2, 0x2085, 0x100, 4),
    (0x20af, 0x20b0, 2, 0x20b0, 0x100, 4),
    (0x20da, 0x20da, 2, 0x20de, 0x100, 4),
    (0x20e6, 0x20e6, 2, 0x20af, 0x100, 4),
    (0x2108, 0x215c, 2, 0x2108, 0x100, 4),
];
const C_DIG_301: [Campos; 5] = [
    (0x2078, 0x77777777, 0x77777777, &[]),
    (0x20aa, 0x45805801, 0x45805801, &[]),
    (0x20ab, 0x0, 0x0, &[]),
    (0x2117, 0x101007f, 0x101007f, &[]),
    (0x2157, 0xffff, 0xffff, &[]),
];
const T_PATAS_301: [Tramo; 3] = [
    (0x2883, 0x2885, 2, 0x2883, 0x0, 1),
    (0x28d0, 0x28df, 2, 0x28d0, 0x0, 1),
    (0x28ff, 0x291d, 2, 0x28ff, 0x0, 1),
];
const T_DSC_301: [Tramo; 1] = [
    (0x3000, 0x3025, 2, 0x3000, 0x5c, 3),
];
const T_DPP_302: [Tramo; 8] = [
    (0xcc5, 0xcdd, 2, 0xcc5, 0x16b, 5),
    (0xce0, 0xce3, 2, 0xcf1, 0x16b, 5),
    (0xcea, 0xcf7, 2, 0xcf9, 0x16b, 5),
    (0xcfd, 0xd06, 2, 0xd0c, 0x16b, 5),
    (0xd1a, 0xd1a, 2, 0xd20, 0x16b, 5),
    (0xd28, 0xd2e, 2, 0xd2e, 0x16b, 5),
    (0xd63, 0xd63, 2, 0xd87, 0x16b, 5),
    (0xda1, 0xde0, 2, 0xdd1, 0x16b, 5),
];
const T_MPCC_302: [Tramo; 1] = [
    (0x1271, 0x127d, 3, 0x0, 0x20, 5),
];
const T_CERROJO_302: [Tramo; 1] = [
    (0x1361, 0x1361, 3, 0x513, 0x5, 5),
];
const T_MPC_302: [Tramo; 1] = [
    (0x1385, 0x1388, 3, 0x580, 0x4, 5),
];
const T_OGAM_302: [Tramo; 6] = [
    (0x13af, 0x13b0, 3, 0x101, 0x80, 5),
    (0x13b2, 0x13b4, 3, 0x104, 0x80, 5),
    (0x13b8, 0x13bd, 3, 0x10d, 0x80, 5),
    (0x13be, 0x13d1, 3, 0x116, 0x80, 5),
    (0x13d5, 0x13da, 3, 0x130, 0x80, 5),
    (0x13db, 0x13eb, 3, 0x139, 0x80, 5),
];
const T_CSC_302: [Tramo; 1] = [
    (0x15b7, 0x15bd, 3, 0x595, 0xd, 5),
];
const T_OPP_302: [Tramo; 1] = [
    (0x183c, 0x188c, 2, 0x183c, 0x5a, 5),
];
const T_DSCRM_302: [Tramo; 1] = [
    (0x1a64, 0x1a64, 2, 0x1a64, 0x1, 5),
];
const T_ODM_302: [Tramo; 1] = [
    (0x1aca, 0x1ad0, 2, 0x1aca, 0x10, 5),
];
const T_OTG_302: [Tramo; 3] = [
    (0x1b2a, 0x1b41, 2, 0x1b2a, 0x80, 5),
    (0x1b44, 0x1b92, 2, 0x1b44, 0x80, 5),
    (0x1b97, 0x1b97, 2, 0x1b9b, 0x80, 5),
];
const T_HPD_302: [Tramo; 1] = [
    (0x1f14, 0x1f18, 2, 0x1f14, 0x8, 5),
];
const T_AUX_302: [Tramo; 1] = [
    (0x1f50, 0x1f5a, 2, 0x1f50, 0x1c, 5),
];
const T_DSC_302: [Tramo; 1] = [
    (0x3000, 0x3025, 2, 0x3000, 0x5c, 5),
];
const T_RELOJES_303: [Tramo; 4] = [
    (0xc, 0x6d, 1, 0xc, 0x0, 1),
    (0x71, 0x87, 1, 0x71, 0x0, 1),
    (0x99, 0x9a, 1, 0x99, 0x0, 1),
    (0xa7, 0xb6, 1, 0xa7, 0x0, 1),
];
const T_GENERAL_303: [Tramo; 2] = [
    (0x386, 0x529, 2, 0x386, 0x0, 1),
    (0x52e, 0x546, 2, 0x52e, 0x0, 1),
];
const T_HUBP_303: [Tramo; 4] = [
    (0x5e5, 0x61b, 2, 0x5e5, 0xdc, 2),
    (0x62c, 0x636, 2, 0x629, 0xdc, 2),
    (0x637, 0x660, 2, 0x635, 0xdc, 2),
    (0x66c, 0x67f, 2, 0x66c, 0xdc, 2),
];
const T_DPP_303: [Tramo; 8] = [
    (0xcc5, 0xcdd, 2, 0xcc5, 0x16b, 2),
    (0xce0, 0xce3, 2, 0xcf1, 0x16b, 2),
    (0xcea, 0xcf7, 2, 0xcf9, 0x16b, 2),
    (0xcfd, 0xd06, 2, 0xd0c, 0x16b, 2),
    (0xd1a, 0xd1a, 2, 0xd20, 0x16b, 2),
    (0xd28, 0xd2e, 2, 0xd2e, 0x16b, 2),
    (0xd63, 0xd63, 2, 0xd87, 0x16b, 2),
    (0xda1, 0xde0, 2, 0xdd1, 0x16b, 2),
];
const T_MPCC_303: [Tramo; 1] = [
    (0x1271, 0x127d, 3, 0x0, 0x20, 2),
];
const T_CERROJO_303: [Tramo; 1] = [
    (0x1361, 0x1361, 3, 0x513, 0x5, 2),
];
const T_MPC_303: [Tramo; 1] = [
    (0x1385, 0x1388, 3, 0x580, 0x4, 2),
];
const T_OGAM_303: [Tramo; 6] = [
    (0x13af, 0x13b0, 3, 0x101, 0x80, 2),
    (0x13b2, 0x13b4, 3, 0x104, 0x80, 2),
    (0x13b8, 0x13bd, 3, 0x10d, 0x80, 2),
    (0x13be, 0x13d1, 3, 0x116, 0x80, 2),
    (0x13d5, 0x13da, 3, 0x130, 0x80, 2),
    (0x13db, 0x13eb, 3, 0x139, 0x80, 2),
];
const T_CSC_303: [Tramo; 1] = [
    (0x15b7, 0x15bd, 3, 0x599, 0xd, 2),
];
const T_OPP_303: [Tramo; 1] = [
    (0x183c, 0x188c, 2, 0x183c, 0x5a, 2),
];
const T_DSCRM_303: [Tramo; 1] = [
    (0x1a64, 0x1a64, 2, 0x1a64, 0x1, 2),
];
const T_ODM_303: [Tramo; 1] = [
    (0x1aca, 0x1ad0, 2, 0x1aca, 0x10, 2),
];
const T_OTG_303: [Tramo; 3] = [
    (0x1b2a, 0x1b41, 2, 0x1b2a, 0x80, 2),
    (0x1b44, 0x1b92, 2, 0x1b44, 0x80, 2),
    (0x1b97, 0x1b97, 2, 0x1b9b, 0x80, 2),
];
const T_I2C_303: [Tramo; 2] = [
    (0x1e98, 0x1ea5, 2, 0x1e98, 0x0, 1),
    (0x1eae, 0x1eb2, 2, 0x1eae, 0x0, 1),
];
const T_HPD_303: [Tramo; 1] = [
    (0x1f14, 0x1f18, 2, 0x1f14, 0x8, 2),
];
const T_AUX_303: [Tramo; 1] = [
    (0x1f50, 0x1f5a, 2, 0x1f50, 0x1c, 2),
];
const T_DIG_303: [Tramo; 15] = [
    (0x2068, 0x206b, 2, 0x208b, 0x100, 2),
    (0x2071, 0x207b, 2, 0x2093, 0x100, 2),
    (0x207c, 0x207c, 2, 0x2075, 0x100, 2),
    (0x2086, 0x2087, 2, 0x209f, 0x100, 2),
    (0x2088, 0x2088, 2, 0x20a6, 0x100, 2),
    (0x2095, 0x2095, 2, 0x209e, 0x100, 2),
    (0x2096, 0x209b, 2, 0x20a7, 0x100, 2),
    (0x20a0, 0x20aa, 2, 0x2078, 0x100, 2),
    (0x20ab, 0x20ab, 2, 0x2074, 0x100, 2),
    (0x20ac, 0x20ac, 2, 0x2083, 0x100, 2),
    (0x20ad, 0x20ad, 2, 0x2085, 0x100, 2),
    (0x20af, 0x20b0, 2, 0x20b0, 0x100, 2),
    (0x20da, 0x20da, 2, 0x20de, 0x100, 2),
    (0x20e6, 0x20e6, 2, 0x20af, 0x100, 2),
    (0x2108, 0x215c, 2, 0x2108, 0x100, 2),
];
const T_PATAS_303: [Tramo; 2] = [
    (0x2883, 0x28d7, 2, 0x2883, 0x0, 1),
    (0x28ff, 0x291d, 2, 0x28ff, 0x0, 1),
];
const T_DSC_303: [Tramo; 1] = [
    (0x3000, 0x3025, 2, 0x3000, 0x5c, 2),
];
const T_RELOJES_312: [Tramo; 2] = [
    (0xc, 0x39, 1, 0xc, 0x0, 1),
    (0x64, 0xb6, 1, 0x64, 0x0, 1),
];
const C_RELOJES_312: [Campos; 5] = [
    (0x80, 0xfffcb33, 0xfffcb33, &[]),
    (0x84, 0xfffcb33, 0xfffcb33, &[]),
    (0x88, 0xfffcb33, 0xfffcb33, &[]),
    (0x8c, 0xfffcb33, 0xfffcb33, &[]),
    (0xab, 0x11100037, 0x11100077, &[]),
];
const T_GENERAL_312: [Tramo; 23] = [
    (0x80, 0x87, 2, 0x80, 0x0, 1),
    (0xa1, 0xa6, 2, 0x89, 0x0, 1),
    (0xb2, 0xb2, 2, 0x93, 0x0, 1),
    (0x386, 0x40b, 2, 0x386, 0x0, 1),
    (0x493, 0x494, 2, 0x475, 0x0, 1),
    (0x505, 0x50b, 2, 0x4f9, 0x0, 1),
    (0x50c, 0x50c, 2, 0x501, 0x0, 1),
    (0x50d, 0x50d, 2, 0x503, 0x0, 1),
    (0x50e, 0x510, 2, 0x506, 0x0, 1),
    (0x511, 0x511, 2, 0x50a, 0x0, 1),
    (0x512, 0x512, 2, 0x50c, 0x0, 1),
    (0x513, 0x515, 2, 0x50f, 0x0, 1),
    (0x516, 0x516, 2, 0x513, 0x0, 1),
    (0x517, 0x517, 2, 0x515, 0x0, 1),
    (0x518, 0x51a, 2, 0x518, 0x0, 1),
    (0x51b, 0x51b, 2, 0x51c, 0x0, 1),
    (0x51c, 0x51c, 2, 0x51e, 0x0, 1),
    (0x51f, 0x52b, 2, 0x524, 0x0, 1),
    (0x52e, 0x52e, 2, 0x531, 0x0, 1),
    (0x53f, 0x540, 2, 0x504, 0x0, 1),
    (0x541, 0x542, 2, 0x50d, 0x0, 1),
    (0x543, 0x544, 2, 0x516, 0x0, 1),
    (0x545, 0x546, 2, 0x51f, 0x0, 1),
];
const C_GENERAL_312: [Campos; 1] = [
    (0x508, 0x333, 0x333, &[]),
];
const C_HUBP_312: [Campos; 7] = [
    (0x5e5, 0x77f, 0x77f, &[]),
    (0x5e6, 0x30c7, 0x30c7, &[]),
    (0x5f3, 0xfffff3fb, 0xfffff3fb, &[]),
    (0x61a, 0xf1313, 0xf1313, &[]),
    (0x62e, 0xf0ffffff, 0xf0ffffff, &[]),
    (0x66c, 0xffff0000, 0xffff9ff0, &[(0, 4, 9), (12, 15, 1)]),
    (0x678, 0xdf131711, 0xdf131711, &[]),
];
const T_CSC_312: [Tramo; 1] = [
    (0x15b7, 0x15bd, 3, 0x5a1, 0xd, 4),
];
const C_ODM_312: [Campos; 2] = [
    (0x1acb, 0x1, 0xff0303, &[(2, 8, 2), (8, 16, 4), (12, 20, 4)]),
    (0x1ad0, 0xffff, 0xffff, &[]),
];
const C_OTG_312: [Campos; 6] = [
    (0x1b2e, 0x1, 0x3, &[]),
    (0x1b38, 0x1, 0x1, &[]),
    (0x1b41, 0x17301, 0x17301, &[]),
    (0x1b68, 0xf778337f, 0xf778337f, &[]),
    (0x1b90, 0x0, 0x0, &[]),
    (0x1b92, 0xc0070400, 0xc0070400, &[]),
];
const T_DIG_312: [Tramo; 15] = [
    (0x2068, 0x206b, 2, 0x208b, 0x100, 5),
    (0x2071, 0x207b, 2, 0x2093, 0x100, 5),
    (0x207c, 0x207c, 2, 0x2075, 0x100, 5),
    (0x2086, 0x2087, 2, 0x209f, 0x100, 5),
    (0x2088, 0x2088, 2, 0x20a6, 0x100, 5),
    (0x2095, 0x2095, 2, 0x209e, 0x100, 5),
    (0x2096, 0x209b, 2, 0x20a7, 0x100, 5),
    (0x20a0, 0x20aa, 2, 0x2078, 0x100, 5),
    (0x20ab, 0x20ab, 2, 0x2074, 0x100, 5),
    (0x20ac, 0x20ac, 2, 0x2083, 0x100, 5),
    (0x20ad, 0x20ad, 2, 0x2085, 0x100, 5),
    (0x20af, 0x20b0, 2, 0x20b0, 0x100, 5),
    (0x20da, 0x20da, 2, 0x20de, 0x100, 5),
    (0x20e6, 0x20e6, 2, 0x20af, 0x100, 5),
    (0x2108, 0x215c, 2, 0x2108, 0x100, 5),
];
const T_PATAS_312: [Tramo; 3] = [
    (0x2883, 0x2884, 2, 0x2f14, 0x0, 1),
    (0x2888, 0x288b, 2, 0x2f19, 0x0, 1),
    (0x28d0, 0x291d, 2, 0x28d0, 0x0, 1),
];
const C_PATAS_312: [Campos; 1] = [
    (0x2888, 0xc000ffff, 0xc000ffff, &[]),
];
const C_RELOJES_314: [Campos; 5] = [
    (0x80, 0xfffc333, 0xfffc333, &[]),
    (0x84, 0xfffc333, 0xfffc333, &[]),
    (0x88, 0xfffc333, 0xfffc333, &[]),
    (0x8c, 0xfffc333, 0xfffc333, &[]),
    (0xab, 0x11100037, 0x11100077, &[]),
];
const T_GENERAL_314: [Tramo; 23] = [
    (0x80, 0x87, 2, 0x80, 0x0, 1),
    (0xa1, 0xa6, 2, 0x89, 0x0, 1),
    (0xb2, 0xb2, 2, 0x95, 0x0, 1),
    (0x386, 0x40b, 2, 0x386, 0x0, 1),
    (0x493, 0x494, 2, 0x475, 0x0, 1),
    (0x505, 0x50b, 2, 0x4f9, 0x0, 1),
    (0x50c, 0x50c, 2, 0x501, 0x0, 1),
    (0x50d, 0x50d, 2, 0x503, 0x0, 1),
    (0x50e, 0x510, 2, 0x506, 0x0, 1),
    (0x511, 0x511, 2, 0x50a, 0x0, 1),
    (0x512, 0x512, 2, 0x50c, 0x0, 1),
    (0x513, 0x515, 2, 0x50f, 0x0, 1),
    (0x516, 0x516, 2, 0x513, 0x0, 1),
    (0x517, 0x517, 2, 0x515, 0x0, 1),
    (0x518, 0x51a, 2, 0x518, 0x0, 1),
    (0x51b, 0x51b, 2, 0x51c, 0x0, 1),
    (0x51c, 0x51c, 2, 0x51e, 0x0, 1),
    (0x51f, 0x52b, 2, 0x524, 0x0, 1),
    (0x52e, 0x52e, 2, 0x531, 0x0, 1),
    (0x53f, 0x540, 2, 0x504, 0x0, 1),
    (0x541, 0x542, 2, 0x50d, 0x0, 1),
    (0x543, 0x544, 2, 0x516, 0x0, 1),
    (0x545, 0x546, 2, 0x51f, 0x0, 1),
];
const T_DSCRM_314: [Tramo; 1] = [
    (0x1a64, 0x1a64, 2, 0x1a64, 0x1, 4),
];
const T_OTG_314: [Tramo; 4] = [
    (0x1b2a, 0x1b41, 2, 0x1b2a, 0x80, 4),
    (0x1b44, 0x1b68, 2, 0x1b44, 0x80, 4),
    (0x1b6a, 0x1b92, 2, 0x1b69, 0x80, 4),
    (0x1b97, 0x1b97, 2, 0x1b9a, 0x80, 4),
];
const C_OTG_314: [Campos; 6] = [
    (0x1b2e, 0x1, 0x3, &[]),
    (0x1b38, 0x1, 0x1, &[]),
    (0x1b41, 0x17301, 0x17301, &[]),
    (0x1b68, 0xf7783379, 0xf7783379, &[]),
    (0x1b90, 0x0, 0x0, &[]),
    (0x1b92, 0xc0070400, 0xc0070400, &[]),
];
const T_DIG_314: [Tramo; 14] = [
    (0x2068, 0x207b, 2, 0x208b, 0x100, 5),
    (0x207c, 0x207c, 2, 0x2075, 0x100, 5),
    (0x2086, 0x2087, 2, 0x20a0, 0x100, 5),
    (0x2088, 0x2088, 2, 0x20a7, 0x100, 5),
    (0x2095, 0x2095, 2, 0x209f, 0x100, 5),
    (0x2096, 0x209b, 2, 0x20a8, 0x100, 5),
    (0x20a0, 0x20aa, 2, 0x2078, 0x100, 5),
    (0x20ab, 0x20ab, 2, 0x2074, 0x100, 5),
    (0x20ac, 0x20ac, 2, 0x2083, 0x100, 5),
    (0x20ad, 0x20ad, 2, 0x2085, 0x100, 5),
    (0x20af, 0x20b0, 2, 0x20b1, 0x100, 5),
    (0x20da, 0x20da, 2, 0x20df, 0x100, 5),
    (0x20e6, 0x20e6, 2, 0x20b0, 0x100, 5),
    (0x2108, 0x215a, 2, 0x2108, 0x100, 5),
];
const C_DIG_314: [Campos; 10] = [
    (0x2068, 0xd10f7177, 0xd10f7177, &[]),
    (0x2075, 0x3f1331, 0x3f1331, &[]),
    (0x2078, 0x77777777, 0x77777777, &[]),
    (0x20aa, 0x45805801, 0x45805801, &[]),
    (0x20ab, 0x0, 0x0, &[]),
    (0x2109, 0x7000007, 0x7000007, &[]),
    (0x210d, 0x11f1, 0x11f1, &[]),
    (0x2113, 0x1103ffff, 0x1103ffff, &[]),
    (0x2117, 0x101007f, 0x101007f, &[]),
    (0x2157, 0xffff, 0xffff, &[]),
];
const T_DSC_314: [Tramo; 1] = [
    (0x3000, 0x3025, 2, 0x3000, 0x5c, 4),
];
const C_DIG_315: [Campos; 9] = [
    (0x2075, 0x3f1331, 0x3f1331, &[]),
    (0x2078, 0x77777777, 0x77777777, &[]),
    (0x20aa, 0xc5805801, 0xc5805801, &[]),
    (0x20ab, 0x0, 0x0, &[]),
    (0x2117, 0x101007f, 0x101007f, &[]),
    (0x213a, 0x3f073f07, 0x3f073f07, &[]),
    (0x213b, 0x3f073f07, 0x3f073f07, &[]),
    (0x213c, 0x3f073f07, 0x3f073f07, &[]),
    (0x2157, 0xffff, 0xffff, &[]),
];
const C_PATAS_315: [Campos; 2] = [
    (0x2888, 0xc000ffff, 0xc000ffff, &[]),
    (0x2889, 0xc000ffff, 0xc000ffff, &[]),
];
const C_DIG_316: [Campos; 10] = [
    (0x2075, 0x3f1331, 0x3f1331, &[]),
    (0x2078, 0x77777777, 0x77777777, &[]),
    (0x20aa, 0xc5805801, 0xc5805801, &[]),
    (0x20ab, 0x0, 0x0, &[]),
    (0x2113, 0x1103ffff, 0x1103ffff, &[]),
    (0x2117, 0x101007f, 0x101007f, &[]),
    (0x213a, 0x3f073f07, 0x3f073f07, &[]),
    (0x213b, 0x3f073f07, 0x3f073f07, &[]),
    (0x213c, 0x3f073f07, 0x3f073f07, &[]),
    (0x2157, 0xffff, 0xffff, &[]),
];
const T_GENERAL_320: [Tramo; 20] = [
    (0x80, 0x87, 2, 0x80, 0x0, 1),
    (0xa1, 0xa6, 2, 0x89, 0x0, 1),
    (0xb2, 0xb2, 2, 0x95, 0x0, 1),
    (0x386, 0x40b, 2, 0x386, 0x0, 1),
    (0x493, 0x494, 2, 0x475, 0x0, 1),
    (0x505, 0x508, 2, 0x4f9, 0x0, 1),
    (0x509, 0x509, 2, 0x4fe, 0x0, 1),
    (0x50a, 0x50d, 2, 0x500, 0x0, 1),
    (0x50e, 0x50e, 2, 0x507, 0x0, 1),
    (0x50f, 0x512, 2, 0x509, 0x0, 1),
    (0x513, 0x513, 2, 0x510, 0x0, 1),
    (0x514, 0x517, 2, 0x512, 0x0, 1),
    (0x518, 0x518, 2, 0x519, 0x0, 1),
    (0x519, 0x51c, 2, 0x51b, 0x0, 1),
    (0x51f, 0x52b, 2, 0x525, 0x0, 1),
    (0x52e, 0x52e, 2, 0x532, 0x0, 1),
    (0x53f, 0x540, 2, 0x505, 0x0, 1),
    (0x541, 0x542, 2, 0x50e, 0x0, 1),
    (0x543, 0x544, 2, 0x517, 0x0, 1),
    (0x545, 0x546, 2, 0x520, 0x0, 1),
];
const C_GENERAL_320: [Campos; 2] = [
    (0x505, 0x1ff, 0xfffff, &[(12, 10, 9)]),
    (0x508, 0x33, 0x33, &[]),
];
const T_HUBP_320: [Tramo; 6] = [
    (0x5e5, 0x5f4, 2, 0x5e5, 0xdc, 4),
    (0x5f6, 0x5f7, 2, 0x5f8, 0xdc, 4),
    (0x607, 0x61b, 2, 0x607, 0xdc, 4),
    (0x62c, 0x636, 2, 0x628, 0xdc, 4),
    (0x637, 0x660, 2, 0x634, 0xdc, 4),
    (0x66c, 0x67f, 2, 0x66c, 0xdc, 4),
];
const C_HUBP_320: [Campos; 8] = [
    (0x5e5, 0x77f, 0x77f, &[]),
    (0x5e6, 0x30c7, 0x30c7, &[]),
    (0x5f3, 0xfffff3fb, 0xfffff3fb, &[]),
    (0x5f4, 0xf0f11111, 0xf0f11111, &[]),
    (0x61a, 0xf1313, 0xf1313, &[]),
    (0x62e, 0xf0ffffff, 0xf0ffffff, &[]),
    (0x66c, 0xffff0000, 0xfffffff0, &[(0, 4, 11), (12, 15, 1)]),
    (0x678, 0x1f131711, 0x1f131711, &[]),
];
const T_DPP_320: [Tramo; 7] = [
    (0xcc5, 0xcdd, 2, 0xcc5, 0x16b, 4),
    (0xce0, 0xce3, 2, 0xcf1, 0x16b, 4),
    (0xcea, 0xcf7, 2, 0xcf9, 0x16b, 4),
    (0xcfd, 0xd06, 2, 0xd0c, 0x16b, 4),
    (0xd1a, 0xd1a, 2, 0xd20, 0x16b, 4),
    (0xd28, 0xd2e, 2, 0xd2e, 0x16b, 4),
    (0xda1, 0xda1, 2, 0xd87, 0x16b, 4),
];
const C_DPP_320: [Campos; 7] = [
    (0xcc5, 0x70001510, 0x70055510, &[(16, 14, 1), (18, 16, 1), (20, 18, 1)]),
    (0xccf, 0x7f, 0x7f, &[]),
    (0xcd0, 0x133111, 0x133111, &[]),
    (0xcf1, 0x3ffffff, 0x7ffffff, &[]),
    (0xcf3, 0x3ffffff, 0x7ffffff, &[]),
    (0xcf5, 0x3ffffff, 0x7ffffff, &[]),
    (0xd28, 0x3, 0x3, &[]),
];
const T_MPCC_320: [Tramo; 2] = [
    (0x1271, 0x1279, 3, 0x0, 0x15, 4),
    (0x127a, 0x127d, 3, 0xa, 0x15, 4),
];
const T_CERROJO_320: [Tramo; 1] = [
    (0x1361, 0x1361, 3, 0x3ab, 0x5, 4),
];
const T_MPC_320: [Tramo; 1] = [
    (0x1385, 0x1388, 3, 0x3d8, 0x4, 4),
];
const T_OGAM_320: [Tramo; 6] = [
    (0x13af, 0x13b0, 3, 0xa9, 0x5e, 4),
    (0x13b2, 0x13b4, 3, 0xac, 0x5e, 4),
    (0x13b8, 0x13bd, 3, 0xb5, 0x5e, 4),
    (0x13be, 0x13d1, 3, 0xbe, 0x5e, 4),
    (0x13d5, 0x13da, 3, 0xd8, 0x5e, 4),
    (0x13db, 0x13eb, 3, 0xe1, 0x5e, 4),
];
const T_CSC_320: [Tramo; 1] = [
    (0x15b7, 0x15bd, 3, 0x3f1, 0xd, 4),
];
const C_DIG_320: [Campos; 13] = [
    (0x2068, 0xd10f7177, 0xd10f7177, &[]),
    (0x2075, 0x3f1331, 0x3f1331, &[]),
    (0x2078, 0x77777777, 0x77777777, &[]),
    (0x20aa, 0xc5805801, 0xc5805801, &[]),
    (0x20ab, 0x0, 0x0, &[]),
    (0x2109, 0x7000007, 0x7000007, &[]),
    (0x210d, 0x11f1, 0x11f1, &[]),
    (0x2113, 0x1103ffff, 0x1103ffff, &[]),
    (0x2117, 0x101007f, 0x101007f, &[]),
    (0x213a, 0x3f073f07, 0x3f073f07, &[]),
    (0x213b, 0x3f073f07, 0x3f073f07, &[]),
    (0x213c, 0x3f073f07, 0x3f073f07, &[]),
    (0x2157, 0xffff, 0xffff, &[]),
];
const T_RELOJES_350: [Tramo; 1] = [
    (0x64, 0xb6, 1, 0x64, 0x0, 1),
];
const T_GENERAL_350: [Tramo; 28] = [
    (0x80, 0x87, 2, 0x80, 0x0, 1),
    (0xa1, 0xa6, 2, 0x89, 0x0, 1),
    (0xb2, 0xb2, 2, 0xa0, 0x0, 1),
    (0x386, 0x40b, 2, 0x386, 0x0, 1),
    (0x493, 0x494, 2, 0x475, 0x0, 1),
    (0x505, 0x508, 2, 0x4f9, 0x0, 1),
    (0x509, 0x509, 2, 0x4fe, 0x0, 1),
    (0x50a, 0x50b, 2, 0x500, 0x0, 1),
    (0x50c, 0x50c, 2, 0x503, 0x0, 1),
    (0x50d, 0x50d, 2, 0x505, 0x0, 1),
    (0x50e, 0x50e, 2, 0x509, 0x0, 1),
    (0x50f, 0x510, 2, 0x50b, 0x0, 1),
    (0x511, 0x511, 2, 0x50e, 0x0, 1),
    (0x512, 0x512, 2, 0x510, 0x0, 1),
    (0x513, 0x513, 2, 0x514, 0x0, 1),
    (0x514, 0x515, 2, 0x516, 0x0, 1),
    (0x516, 0x516, 2, 0x519, 0x0, 1),
    (0x517, 0x517, 2, 0x51b, 0x0, 1),
    (0x518, 0x518, 2, 0x51f, 0x0, 1),
    (0x519, 0x51a, 2, 0x521, 0x0, 1),
    (0x51b, 0x51b, 2, 0x524, 0x0, 1),
    (0x51c, 0x51c, 2, 0x526, 0x0, 1),
    (0x51f, 0x52b, 2, 0x52e, 0x0, 1),
    (0x52e, 0x52e, 2, 0x53b, 0x0, 1),
    (0x53f, 0x540, 2, 0x507, 0x0, 1),
    (0x541, 0x542, 2, 0x512, 0x0, 1),
    (0x543, 0x544, 2, 0x51d, 0x0, 1),
    (0x545, 0x546, 2, 0x528, 0x0, 1),
];
const C_GENERAL_350: [Campos; 2] = [
    (0x505, 0x1ff, 0x7fc7fdff, &[(12, 10, 9), (23, 22, 9)]),
    (0x508, 0x33, 0x33, &[]),
];
const C_HUBP_350: [Campos; 8] = [
    (0x5e5, 0x77f, 0x77f, &[]),
    (0x5e6, 0x30c7, 0x30c7, &[]),
    (0x5f3, 0xfffff3fb, 0xfffff3fb, &[]),
    (0x5f4, 0xf0f11111, 0xf0f11111, &[]),
    (0x61a, 0xf1313, 0xf1313, &[]),
    (0x62e, 0xf0ffffff, 0xf0ffffff, &[]),
    (0x66c, 0xffff0000, 0xfffffff0, &[(0, 4, 11), (12, 15, 1)]),
    (0x678, 0xdf131711, 0xdf131711, &[]),
];
const T_OTG_350: [Tramo; 9] = [
    (0x1b2a, 0x1b33, 2, 0x1b2a, 0x80, 4),
    (0x1b34, 0x1b41, 2, 0x1b36, 0x80, 4),
    (0x1b44, 0x1b44, 2, 0x1b45, 0x80, 4),
    (0x1b4a, 0x1b4a, 2, 0x1b4a, 0x80, 4),
    (0x1b4c, 0x1b4c, 2, 0x1b4d, 0x80, 4),
    (0x1b68, 0x1b68, 2, 0x1b65, 0x80, 4),
    (0x1b6a, 0x1b6f, 2, 0x1b66, 0x80, 4),
    (0x1b86, 0x1b92, 2, 0x1b84, 0x80, 4),
    (0x1b97, 0x1b97, 2, 0x1b99, 0x80, 4),
];
const C_OTG_350: [Campos; 7] = [
    (0x1b2e, 0x1, 0x3, &[]),
    (0x1b38, 0x1, 0x1, &[]),
    (0x1b41, 0x17301, 0x17301, &[]),
    (0x1b4a, 0x7fff7fff, 0x7fff7fff, &[]),
    (0x1b68, 0xf7783379, 0xf7783379, &[]),
    (0x1b90, 0x0, 0x0, &[]),
    (0x1b92, 0xc0070400, 0xc0070400, &[]),
];
const C_I2C_350: [Campos; 5] = [
    (0x1ea3, 0xfffffff7, 0xfffffff7, &[]),
    (0x1ea5, 0xfffffff7, 0xfffffff7, &[]),
    (0x1ea7, 0xfffffff7, 0xfffffff7, &[]),
    (0x1ea9, 0xfffffff7, 0xfffffff7, &[]),
    (0x1eab, 0xfffffff7, 0xfffffff7, &[]),
];
const T_DIG_350: [Tramo; 15] = [
    (0x2068, 0x2068, 2, 0x2093, 0x124, 5),
    (0x206b, 0x207b, 2, 0x2098, 0x124, 5),
    (0x207c, 0x207c, 2, 0x2075, 0x124, 5),
    (0x2086, 0x2087, 2, 0x20aa, 0x124, 5),
    (0x2088, 0x2088, 2, 0x20b1, 0x124, 5),
    (0x2095, 0x2095, 2, 0x20a9, 0x124, 5),
    (0x2096, 0x209b, 2, 0x20b2, 0x124, 5),
    (0x20a0, 0x20aa, 2, 0x2078, 0x124, 5),
    (0x20ab, 0x20ab, 2, 0x2074, 0x124, 5),
    (0x20ac, 0x20ac, 2, 0x2083, 0x124, 5),
    (0x20ad, 0x20ad, 2, 0x2085, 0x124, 5),
    (0x20af, 0x20b0, 2, 0x20bc, 0x124, 5),
    (0x20da, 0x20da, 2, 0x20eb, 0x124, 5),
    (0x20e6, 0x20e6, 2, 0x20ba, 0x124, 5),
    (0x2108, 0x215a, 2, 0x211e, 0x124, 5),
];
const C_DIG_350: [Campos; 14] = [
    (0x2068, 0x37177, 0x37177, &[]),
    (0x2071, 0x313f031f, 0x313f031f, &[]),
    (0x2075, 0x3f1331, 0x3f1331, &[]),
    (0x2078, 0x77777777, 0x77777777, &[]),
    (0x20aa, 0xc5805801, 0xc5805801, &[]),
    (0x20ab, 0x0, 0x0, &[]),
    (0x2109, 0x7000007, 0x7000007, &[]),
    (0x210d, 0x11f1, 0x11f1, &[]),
    (0x2113, 0x1103ffff, 0x1103ffff, &[]),
    (0x2117, 0x101007f, 0x101007f, &[]),
    (0x213a, 0x3f073f07, 0x3f073f07, &[]),
    (0x213b, 0x3f073f07, 0x3f073f07, &[]),
    (0x213c, 0x3f073f07, 0x3f073f07, &[]),
    (0x2157, 0xffff, 0xffff, &[]),
];
const C_DSC_350: [Campos; 1] = [
    (0x3000, 0x111, 0x111, &[]),
];
const C_RELOJES_410: [Campos; 4] = [
    (0x80, 0xfffc333, 0xfffc333, &[]),
    (0x84, 0xfffc333, 0xfffc333, &[]),
    (0x88, 0xfffc333, 0xfffc333, &[]),
    (0x8c, 0xfffc333, 0xfffc333, &[]),
];
const T_GENERAL_410: [Tramo; 18] = [
    (0x80, 0x87, 2, 0x80, 0x0, 1),
    (0xa1, 0xa6, 2, 0x89, 0x0, 1),
    (0xb2, 0xb2, 2, 0xa0, 0x0, 1),
    (0x386, 0x40b, 2, 0x386, 0x0, 1),
    (0x493, 0x494, 2, 0x475, 0x0, 1),
    (0x505, 0x508, 2, 0x4f9, 0x0, 1),
    (0x509, 0x509, 2, 0x4fe, 0x0, 1),
    (0x50a, 0x50a, 2, 0x500, 0x0, 1),
    (0x50b, 0x50c, 2, 0x502, 0x0, 1),
    (0x50d, 0x50d, 2, 0x50a, 0x0, 1),
    (0x50e, 0x50e, 2, 0x511, 0x0, 1),
    (0x50f, 0x50f, 2, 0x513, 0x0, 1),
    (0x510, 0x511, 2, 0x515, 0x0, 1),
    (0x512, 0x512, 2, 0x51d, 0x0, 1),
    (0x51f, 0x52b, 2, 0x527, 0x0, 1),
    (0x52e, 0x52e, 2, 0x534, 0x0, 1),
    (0x53f, 0x540, 2, 0x50e, 0x0, 1),
    (0x541, 0x542, 2, 0x521, 0x0, 1),
];
const C_GENERAL_410: [Campos; 2] = [
    (0x505, 0x1ff, 0x1ffbff, &[(12, 11, 9)]),
    (0x508, 0x33, 0x33, &[]),
];
const T_HUBP_410: [Tramo; 8] = [
    (0x5e5, 0x5e9, 2, 0x5e5, 0xdc, 4),
    (0x5ea, 0x5f4, 2, 0x5eb, 0xdc, 4),
    (0x5f6, 0x5f7, 2, 0x5fc, 0xdc, 4),
    (0x607, 0x60b, 2, 0x607, 0xdc, 4),
    (0x61a, 0x61b, 2, 0x612, 0xdc, 4),
    (0x62c, 0x636, 2, 0x620, 0xdc, 4),
    (0x637, 0x660, 2, 0x62c, 0xdc, 4),
    (0x66c, 0x67f, 2, 0x66d, 0xdc, 4),
];
const C_HUBP_410: [Campos; 15] = [
    (0x5e5, 0x77f, 0x77f, &[]),
    (0x5e6, 0x30c7, 0x30c7, &[]),
    (0x5e9, 0x3fff3fff, 0xffffffff, &[]),
    (0x5eb, 0x3fff3fff, 0xffffffff, &[]),
    (0x5ed, 0x3fff3fff, 0xffffffff, &[]),
    (0x5ef, 0x3fff3fff, 0xffffffff, &[]),
    (0x5f3, 0xfffff3fb, 0xfffff3fb, &[]),
    (0x5f4, 0xf0f11111, 0xf0f11111, &[]),
    (0x607, 0x3fff, 0xffff, &[]),
    (0x608, 0x3fff, 0xffff, &[]),
    (0x62e, 0xf0ffffff, 0xf0ffffff, &[]),
    (0x66c, 0xffff0000, 0xfffffff0, &[(0, 4, 11), (12, 15, 1)]),
    (0x678, 0x1f131711, 0x1f131711, &[]),
    (0x67c, 0x3fff, 0x3fffffff, &[(16, 15, 14)]),
    (0x67f, 0x1fff, 0x3fff, &[]),
];
const T_DPP_410: [Tramo; 6] = [
    (0xcc5, 0xcdd, 2, 0xcc5, 0x16b, 4),
    (0xce0, 0xce3, 2, 0xcf1, 0x16b, 4),
    (0xcea, 0xcf7, 2, 0xd06, 0x16b, 4),
    (0xcfd, 0xd06, 2, 0xd19, 0x16b, 4),
    (0xd1a, 0xd1a, 2, 0xd67, 0x16b, 4),
    (0xda1, 0xda1, 2, 0xdc1, 0x16b, 4),
];
const C_DPP_410: [Campos; 10] = [
    (0xcc5, 0x70001510, 0x70055510, &[(16, 14, 1), (18, 16, 1), (20, 18, 1)]),
    (0xccf, 0x7f, 0x7f, &[]),
    (0xcd0, 0x133111, 0x133111, &[]),
    (0xcd7, 0x31, 0x31, &[]),
    (0xcf1, 0x3ffffff, 0x7ffffff, &[]),
    (0xcf3, 0x3ffffff, 0x7ffffff, &[]),
    (0xcf5, 0x3ffffff, 0x7ffffff, &[]),
    (0xcfe, 0x1fff1fff, 0x3fff3fff, &[]),
    (0xcff, 0x1fff1fff, 0x3fff3fff, &[]),
    (0xd02, 0x1fff1fff, 0x3fff3fff, &[]),
];
const T_CERROJO_410: [Tramo; 1] = [
    (0x1361, 0x1361, 3, 0x2c5, 0x5, 4),
];
const T_MPC_410: [Tramo; 1] = [
    (0x1385, 0x1388, 3, 0x2f2, 0x4, 4),
];
const T_OGAM_410: [Tramo; 6] = [
    (0x13af, 0x13b0, 3, 0x7f, 0x5e, 4),
    (0x13b2, 0x13b4, 3, 0x82, 0x5e, 4),
    (0x13b8, 0x13bd, 3, 0x8b, 0x5e, 4),
    (0x13be, 0x13d1, 3, 0x94, 0x5e, 4),
    (0x13d5, 0x13da, 3, 0xae, 0x5e, 4),
    (0x13db, 0x13eb, 3, 0xb7, 0x5e, 4),
];
const T_CSC_410: [Tramo; 1] = [
    (0x15b7, 0x15bd, 3, 0x30b, 0xd, 4),
];
const T_ODM_410: [Tramo; 2] = [
    (0x1aca, 0x1ace, 2, 0x1aca, 0x10, 4),
    (0x1acf, 0x1ad0, 2, 0x1ad0, 0x10, 4),
];
const C_I2C_410: [Campos; 6] = [
    (0x1e98, 0x30070f, 0x30070f, &[]),
    (0x1ea3, 0xfffffff7, 0xfffffff7, &[]),
    (0x1ea5, 0xfffffff7, 0xfffffff7, &[]),
    (0x1ea7, 0xfffffff7, 0xfffffff7, &[]),
    (0x1ea9, 0xfffffff7, 0xfffffff7, &[]),
    (0x1eab, 0xfffffff7, 0xfffffff7, &[]),
];
const T_HPD_410: [Tramo; 1] = [
    (0x1f14, 0x1f18, 2, 0x175a, 0x8, 4),
];
const T_AUX_410: [Tramo; 1] = [
    (0x1f50, 0x1f5a, 2, 0x16b2, 0x1c, 4),
];
const T_DIG_410: [Tramo; 16] = [
    (0x2068, 0x2068, 2, 0x2093, 0x124, 4),
    (0x206b, 0x207b, 2, 0x2098, 0x124, 4),
    (0x207c, 0x207c, 2, 0x2075, 0x124, 4),
    (0x2086, 0x2087, 2, 0x20aa, 0x124, 4),
    (0x2088, 0x2088, 2, 0x20b1, 0x124, 4),
    (0x2095, 0x2095, 2, 0x20a9, 0x124, 4),
    (0x2096, 0x209b, 2, 0x20b2, 0x124, 4),
    (0x20a0, 0x20aa, 2, 0x2078, 0x124, 4),
    (0x20ab, 0x20ab, 2, 0x2074, 0x124, 4),
    (0x20ac, 0x20ac, 2, 0x2083, 0x124, 4),
    (0x20ad, 0x20ad, 2, 0x2085, 0x124, 4),
    (0x20af, 0x20b0, 2, 0x20bc, 0x124, 4),
    (0x20da, 0x20da, 2, 0x20eb, 0x124, 4),
    (0x20e6, 0x20e6, 2, 0x20ba, 0x124, 4),
    (0x2108, 0x214f, 2, 0x211e, 0x124, 4),
    (0x2153, 0x215a, 2, 0x2169, 0x124, 4),
];
const C_DIG_410: [Campos; 15] = [
    (0x2068, 0x7177, 0x7177, &[]),
    (0x2071, 0x313f031f, 0x313f031f, &[]),
    (0x2075, 0x3f1331, 0x3f1331, &[]),
    (0x2078, 0x77777777, 0x77777777, &[]),
    (0x20aa, 0xc5805801, 0xc5805801, &[]),
    (0x20ab, 0x0, 0x0, &[]),
    (0x2109, 0x0, 0x700, &[(24, 8, 3)]),
    (0x210d, 0xf0, 0xf2, &[(0, 1, 1)]),
    (0x2110, 0xff003110, 0xff003110, &[]),
    (0x2113, 0x1103ffff, 0x1103ffff, &[]),
    (0x2117, 0x101007f, 0x101007f, &[]),
    (0x213a, 0x3f073f07, 0x3f073f07, &[]),
    (0x213b, 0x3f073f07, 0x3f073f07, &[]),
    (0x213c, 0x3f073f07, 0x3f073f07, &[]),
    (0x2157, 0xffff, 0xffff, &[]),
];
const T_FISICO_410: [Tramo; 1] = [
    (0x2946, 0x2946, 2, 0x2946, 0xd8, 4),
];
const T_DSC_410: [Tramo; 3] = [
    (0x3000, 0x3005, 2, 0x3000, 0x5c, 4),
    (0x300a, 0x300b, 2, 0x300a, 0x5c, 4),
    (0x300e, 0x3024, 2, 0x3012, 0x5c, 4),
];
const T_RELOJES_10: [Tramo; 3] = [
    (0xc, 0x64, 1, 0xc, 0x0, 1),
    (0x71, 0x8f, 1, 0x71, 0x0, 1),
    (0xab, 0xaf, 1, 0xab, 0x0, 1),
];
const C_RELOJES_10: [Campos; 6] = [
    (0x64, 0xfff7f, 0xfff7f, &[]),
    (0x74, 0x7c6e035f, 0x7c6e035f, &[]),
    (0x80, 0x333, 0x333, &[]),
    (0x84, 0x333, 0x333, &[]),
    (0x88, 0x333, 0x333, &[]),
    (0x8c, 0x333, 0x333, &[]),
];
const T_GENERAL_10: [Tramo; 7] = [
    (0x80, 0x8f, 2, 0x8a, 0x0, 1),
    (0xb2, 0xb2, 2, 0xad, 0x0, 1),
    (0x386, 0x509, 2, 0x386, 0x0, 1),
    (0x50b, 0x50e, 2, 0x50b, 0x0, 1),
    (0x510, 0x513, 2, 0x510, 0x0, 1),
    (0x515, 0x518, 2, 0x515, 0x0, 1),
    (0x51a, 0x52e, 2, 0x51a, 0x0, 1),
];
const C_GENERAL_10: [Campos; 22] = [
    (0x505, 0x1ff, 0x1ff01ff, &[(12, 16, 9)]),
    (0x508, 0x33, 0x33, &[]),
    (0x509, 0x3fff, 0x1fffff, &[]),
    (0x50b, 0xffff, 0x1fffff, &[]),
    (0x50c, 0xffff, 0x1fffff, &[]),
    (0x50d, 0xffff, 0x1fffff, &[]),
    (0x50e, 0x3fff, 0x1fffff, &[]),
    (0x510, 0xffff, 0x1fffff, &[]),
    (0x511, 0xffff, 0x1fffff, &[]),
    (0x512, 0xffff, 0x1fffff, &[]),
    (0x513, 0x3fff, 0x1fffff, &[]),
    (0x515, 0xffff, 0x1fffff, &[]),
    (0x516, 0xffff, 0x1fffff, &[]),
    (0x517, 0xffff, 0x1fffff, &[]),
    (0x518, 0x3fff, 0x1fffff, &[]),
    (0x51a, 0xffff, 0x1fffff, &[]),
    (0x51b, 0xffff, 0x1fffff, &[]),
    (0x51c, 0xffff, 0x1fffff, &[]),
    (0x528, 0x80007fff, 0xbfffffff, &[(16, 15, 15)]),
    (0x529, 0x80007fff, 0xbfffffff, &[(16, 15, 15)]),
    (0x52a, 0x80007fff, 0xbfffffff, &[(16, 15, 15)]),
    (0x52b, 0x80007fff, 0xbfffffff, &[(16, 15, 15)]),
];
const T_HUBP_10: [Tramo; 8] = [
    (0x5e5, 0x5e7, 2, 0x559, 0xc4, 4),
    (0x5e9, 0x5f7, 2, 0x55c, 0xc4, 4),
    (0x607, 0x608, 2, 0x57b, 0xc4, 4),
    (0x60a, 0x61b, 2, 0x57d, 0xc4, 4),
    (0x62c, 0x634, 2, 0x59b, 0xc4, 4),
    (0x645, 0x650, 2, 0x5b5, 0xc4, 4),
    (0x654, 0x65f, 2, 0x5c1, 0xc4, 4),
    (0x66c, 0x67f, 2, 0x5e0, 0xc4, 4),
];
const C_HUBP_10: [Campos; 4] = [
    (0x5f1, 0x7f1f77, 0x7f1f77, &[]),
    (0x5f2, 0x7f1f77, 0x7f1f77, &[]),
    (0x61a, 0x13737, 0x11113737, &[(17, 20, 1), (18, 24, 1), (19, 28, 1)]),
    (0x61b, 0x3ff730f3, 0xbff730f3, &[(8, 31, 1)]),
];
const T_DPP_10: [Tramo; 7] = [
    (0xcc5, 0xcd0, 2, 0xc3d, 0x11b, 4),
    (0xcd7, 0xcd7, 2, 0xc4c, 0x11b, 4),
    (0xce0, 0xd1a, 2, 0xc58, 0x11b, 4),
    (0xd1b, 0xd1b, 2, 0xca9, 0x11b, 4),
    (0xd28, 0xd2e, 2, 0xcb0, 0x11b, 4),
    (0xd37, 0xd37, 2, 0xcc1, 0x11b, 4),
    (0xda1, 0xda1, 2, 0xd2b, 0x11b, 4),
];
const C_DPP_10: [Campos; 5] = [
    (0xcc5, 0x70151510, 0x70151510, &[]),
    (0xcd0, 0x101111, 0x101111, &[]),
    (0xce0, 0x33, 0x73, &[(16, 6, 1)]),
    (0xd05, 0x0, 0x81000000, &[(0, 24, 1), (4, 31, 1)]),
    (0xd1a, 0x100, 0x100, &[]),
];
const T_MPCC_10: [Tramo; 2] = [
    (0x1271, 0x1276, 2, 0x1630, 0x1b, 4),
    (0x127a, 0x127c, 2, 0x1639, 0x1b, 4),
];
const C_MPCC_10: [Campos; 1] = [
    (0x1276, 0x7f, 0xff, &[]),
];
const T_MPC_10: [Tramo; 1] = [
    (0x1385, 0x1385, 2, 0x172f, 0x1, 4),
];
const T_OPP_10: [Tramo; 4] = [
    (0x183c, 0x1844, 2, 0x183c, 0x5a, 6),
    (0x1845, 0x1847, 2, 0x1848, 0x5a, 6),
    (0x1884, 0x1884, 2, 0x1884, 0x5a, 6),
    (0x188c, 0x188c, 2, 0x188c, 0x5a, 6),
];
const T_ODM_10: [Tramo; 2] = [
    (0x1aca, 0x1acb, 2, 0x1aca, 0x10, 6),
    (0x1acf, 0x1acf, 2, 0x1acd, 0x10, 6),
];
const T_OTG_10: [Tramo; 3] = [
    (0x1b2a, 0x1b4c, 2, 0x1b2a, 0x80, 6),
    (0x1b68, 0x1b68, 2, 0x1b6b, 0x80, 6),
    (0x1b6a, 0x1b97, 2, 0x1b6c, 0x80, 6),
];
const C_OTG_10: [Campos; 2] = [
    (0x1b34, 0x0, 0x0, &[]),
    (0x1b68, 0xf778337f, 0xf778337f, &[]),
];
const C_AUX_10: [Campos; 2] = [
    (0x1f54, 0x1fde5ff3, 0xdfde5ff3, &[(29, 30, 2)]),
    (0x1f5a, 0x703f3770, 0x703f3770, &[]),
];
const T_DIG_10: [Tramo; 2] = [
    (0x2068, 0x210e, 2, 0x2068, 0x100, 6),
    (0x2110, 0x215a, 2, 0x2110, 0x100, 6),
];
const C_DIG_10: [Campos; 5] = [
    (0x2078, 0x33, 0x33, &[]),
    (0x2086, 0x0, 0x0, &[]),
    (0x2087, 0x0, 0x0, &[]),
    (0x2095, 0x0, 0x0, &[]),
    (0x2152, 0x0, 0x0, &[]),
];
const T_PATAS_10: [Tramo; 1] = [
    (0x2883, 0x28ff, 2, 0x2883, 0x0, 1),
];
const C_PATAS_10: [Campos; 1] = [
    (0x28ff, 0x38000ff, 0x3f060ff, &[(8, 13, 1), (9, 14, 1), (28, 20, 3)]),
];
const T_RELOJES_12: [Tramo; 3] = [
    (0xc, 0x64, 1, 0xc, 0x0, 1),
    (0x71, 0x97, 1, 0x71, 0x0, 1),
    (0xab, 0xaf, 1, 0xab, 0x0, 1),
];
const C_RELOJES_12: [Campos; 6] = [
    (0x64, 0xfff7f, 0xfff7f, &[]),
    (0x74, 0x7c6e015b, 0x7c6e015b, &[]),
    (0x80, 0xb33, 0xb33, &[]),
    (0x84, 0xb33, 0xb33, &[]),
    (0x88, 0xb33, 0xb33, &[]),
    (0x8c, 0xb33, 0xb33, &[]),
];
const T_GENERAL_12: [Tramo; 2] = [
    (0xb2, 0xb2, 2, 0xac, 0x0, 1),
    (0x386, 0x40b, 2, 0x480, 0x0, 1),
];
const T_OPP_12: [Tramo; 2] = [
    (0x183c, 0x1844, 2, 0x742, 0x200, 6),
    (0x1845, 0x1845, 2, 0x74e, 0x200, 6),
];
const C_OPP_12: [Campos; 1] = [
    (0x1840, 0x3f3f01, 0x3f3f01, &[]),
];
const T_OTG_12: [Tramo; 9] = [
    (0x1b2a, 0x1b2d, 2, 0x6d3, 0x200, 6),
    (0x1b2f, 0x1b31, 2, 0x6da, 0x200, 6),
    (0x1b33, 0x1b38, 2, 0x6dd, 0x200, 6),
    (0x1b39, 0x1b42, 2, 0x6e7, 0x200, 6),
    (0x1b44, 0x1b4c, 2, 0x6f1, 0x200, 6),
    (0x1b68, 0x1b68, 2, 0x723, 0x200, 6),
    (0x1b6a, 0x1b6f, 2, 0x724, 0x200, 6),
    (0x1b8b, 0x1b8b, 2, 0x70e, 0x200, 6),
    (0x1b97, 0x1b97, 2, 0x73e, 0x200, 6),
];
const C_OTG_12: [Campos; 8] = [
    (0x1b31, 0x3fff, 0x3fff, &[]),
    (0x1b33, 0xffff0001, 0xffff8111, &[(1, 4, 1), (4, 8, 1), (7, 15, 1)]),
    (0x1b34, 0x0, 0x0, &[]),
    (0x1b39, 0x9f30001f, 0x9f333fff, &[(8, 5, 3), (11, 8, 1), (12, 9, 1), (13, 10, 1), (14, 11, 1), (16, 12, 2), (18, 16, 2)]),
    (0x1b41, 0xc0017301, 0xc0017301, &[]),
    (0x1b68, 0x7703311, 0x7713311, &[(19, 16, 1)]),
    (0x1b8b, 0x0, 0x0, &[]),
    (0x1b97, 0x0, 0xfffc000, &[(16, 14, 14)]),
];
const T_I2C_12: [Tramo; 1] = [
    (0x1e98, 0x1eb2, 2, 0x1584, 0x0, 1),
];
const T_HPD_12: [Tramo; 1] = [
    (0x1f14, 0x1f18, 2, 0x1600, 0x8, 6),
];
const T_AUX_12: [Tramo; 1] = [
    (0x1f50, 0x1f5a, 2, 0x1766, 0x1c, 6),
];
const T_DIG_12: [Tramo; 4] = [
    (0x2068, 0x207c, 2, 0x187e, 0x100, 6),
    (0x208c, 0x20e6, 2, 0x18a2, 0x100, 6),
    (0x2108, 0x210e, 2, 0x191e, 0x100, 6),
    (0x2110, 0x213e, 2, 0x1926, 0x100, 6),
];
const C_DIG_12: [Campos; 9] = [
    (0x2076, 0x330, 0x330, &[]),
    (0x2077, 0x3f3f00, 0x3f3f00, &[]),
    (0x2078, 0x33, 0x33, &[]),
    (0x2095, 0x0, 0x0, &[]),
    (0x20ab, 0x0, 0xc0000000, &[(28, 30, 2)]),
    (0x2109, 0x7000007, 0x7000007, &[]),
    (0x210a, 0x0, 0x0, &[]),
    (0x2110, 0xff000110, 0xff000110, &[]),
    (0x212b, 0x10f11111, 0x10f11111, &[]),
];
const T_PATAS_12: [Tramo; 2] = [
    (0x2883, 0x28ff, 2, 0x2099, 0x0, 1),
    (0x291d, 0x291d, 2, 0x2132, 0x0, 1),
];

/// DCN 2.0.
pub static DCN_2_0_0: Tabla = Tabla {
    tramos: [
        &T_RELOJES_200,
        &T_GENERAL_200,
        &T_HUBP_200,
        &T_DPP_200,
        &T_MPCC_200,
        &T_CERROJO_200,
        &T_MPC_200,
        &T_OGAM_200,
        &T_CSC_200,
        &T_OPP_200,
        &T_DSCRM_200,
        &T_ODM_200,
        &T_OTG_200,
        &T_I2C_200,
        &T_HPD_200,
        &T_AUX_200,
        &T_DIG_200,
        &T_PATAS_200,
        &T_FISICO_200,
        &T_DSC_200,
    ],
    campos: [
        &[],
        &C_GENERAL_200,
        &C_HUBP_200,
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &C_OTG_200,
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(0, 0, 0),
        afmt_energia: Sitio(0, 0, 0),
        ogam: Sitio(0, 0, 0),
        matriz: Sitio(0, 0, 0),
        det: Sitio(0, 0, 0),
        compbuf: Sitio(0, 0, 0),
        razon_pixel: Sitio(0, 0, 0),
        fifo: Sitio(0, 0, 0),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0xa1, 0x2),
        panel: Sitio(0, 0, 0),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.0.0.
pub static DCN_3_0_0: Tabla = Tabla {
    tramos: [
        &T_RELOJES_200,
        &T_GENERAL_300,
        &T_HUBP_300,
        &T_DPP_300,
        &T_MPCC_300,
        &T_CERROJO_300,
        &T_MPC_300,
        &T_OGAM_300,
        &T_CSC_300,
        &T_OPP_200,
        &T_DSCRM_200,
        &T_ODM_200,
        &T_OTG_300,
        &T_I2C_200,
        &T_HPD_200,
        &T_AUX_200,
        &T_DIG_300,
        &T_PATAS_200,
        &T_FISICO_300,
        &T_DSC_200,
    ],
    campos: [
        &[],
        &[],
        &C_HUBP_300,
        &C_DPP_300,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_300,
        &C_OTG_300,
        &C_I2C_300,
        &[],
        &[],
        &C_DIG_300,
        &C_PATAS_300,
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x100),
        afmt_energia: Sitio(2, 0x2087, 0x100),
        ogam: Sitio(3, 0x100, 0x80),
        matriz: Sitio(3, 0x14a, 0x80),
        det: Sitio(0, 0, 0),
        compbuf: Sitio(0, 0, 0),
        razon_pixel: Sitio(0, 0, 0),
        fifo: Sitio(0, 0, 0),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0xa1, 0x2),
        panel: Sitio(0, 0, 0),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.0.1.
pub static DCN_3_0_1: Tabla = Tabla {
    tramos: [
        &T_RELOJES_200,
        &T_GENERAL_300,
        &T_HUBP_301,
        &T_DPP_301,
        &T_MPCC_301,
        &T_CERROJO_301,
        &T_MPC_301,
        &T_OGAM_301,
        &T_CSC_301,
        &T_OPP_301,
        &T_DSCRM_301,
        &T_ODM_301,
        &T_OTG_301,
        &T_I2C_301,
        &T_HPD_301,
        &T_AUX_301,
        &T_DIG_301,
        &T_PATAS_301,
        &[],
        &T_DSC_301,
    ],
    campos: [
        &[],
        &[],
        &C_HUBP_300,
        &C_DPP_300,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_300,
        &C_OTG_300,
        &[],
        &[],
        &[],
        &C_DIG_301,
        &[],
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x100),
        afmt_energia: Sitio(2, 0x2087, 0x100),
        ogam: Sitio(3, 0x100, 0x80),
        matriz: Sitio(3, 0x14a, 0x80),
        det: Sitio(0, 0, 0),
        compbuf: Sitio(0, 0, 0),
        razon_pixel: Sitio(0, 0, 0),
        fifo: Sitio(0, 0, 0),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0xa1, 0x2),
        panel: Sitio(0, 0, 0),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.0.2.
pub static DCN_3_0_2: Tabla = Tabla {
    tramos: [
        &T_RELOJES_200,
        &T_GENERAL_300,
        &T_HUBP_300,
        &T_DPP_302,
        &T_MPCC_302,
        &T_CERROJO_302,
        &T_MPC_302,
        &T_OGAM_302,
        &T_CSC_302,
        &T_OPP_302,
        &T_DSCRM_302,
        &T_ODM_302,
        &T_OTG_302,
        &T_I2C_200,
        &T_HPD_302,
        &T_AUX_302,
        &T_DIG_300,
        &T_PATAS_200,
        &T_FISICO_300,
        &T_DSC_302,
    ],
    campos: [
        &[],
        &[],
        &C_HUBP_300,
        &C_DPP_300,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_300,
        &C_OTG_300,
        &C_I2C_300,
        &[],
        &[],
        &C_DIG_300,
        &C_PATAS_300,
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x100),
        afmt_energia: Sitio(2, 0x2087, 0x100),
        ogam: Sitio(3, 0x100, 0x80),
        matriz: Sitio(3, 0x14a, 0x80),
        det: Sitio(0, 0, 0),
        compbuf: Sitio(0, 0, 0),
        razon_pixel: Sitio(0, 0, 0),
        fifo: Sitio(0, 0, 0),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0xa1, 0x2),
        panel: Sitio(0, 0, 0),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.0.3.
pub static DCN_3_0_3: Tabla = Tabla {
    tramos: [
        &T_RELOJES_303,
        &T_GENERAL_303,
        &T_HUBP_303,
        &T_DPP_303,
        &T_MPCC_303,
        &T_CERROJO_303,
        &T_MPC_303,
        &T_OGAM_303,
        &T_CSC_303,
        &T_OPP_303,
        &T_DSCRM_303,
        &T_ODM_303,
        &T_OTG_303,
        &T_I2C_303,
        &T_HPD_303,
        &T_AUX_303,
        &T_DIG_303,
        &T_PATAS_303,
        &[],
        &T_DSC_303,
    ],
    campos: [
        &[],
        &[],
        &C_HUBP_300,
        &C_DPP_300,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_300,
        &C_OTG_300,
        &C_I2C_300,
        &[],
        &[],
        &C_DIG_300,
        &C_PATAS_300,
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x100),
        afmt_energia: Sitio(2, 0x2087, 0x100),
        ogam: Sitio(3, 0x100, 0x80),
        matriz: Sitio(3, 0x14a, 0x80),
        det: Sitio(0, 0, 0),
        compbuf: Sitio(0, 0, 0),
        razon_pixel: Sitio(0, 0, 0),
        fifo: Sitio(0, 0, 0),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(0, 0, 0),
        dominio_dsc: Sitio(0, 0, 0),
        panel: Sitio(0, 0, 0),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.1.2.
pub static DCN_3_1_2: Tabla = Tabla {
    tramos: [
        &T_RELOJES_312,
        &T_GENERAL_312,
        &T_HUBP_301,
        &T_DPP_301,
        &T_MPCC_301,
        &T_CERROJO_301,
        &T_MPC_301,
        &T_OGAM_301,
        &T_CSC_312,
        &T_OPP_301,
        &T_DSCRM_301,
        &T_ODM_301,
        &T_OTG_301,
        &T_I2C_200,
        &T_HPD_302,
        &T_AUX_302,
        &T_DIG_312,
        &T_PATAS_312,
        &[],
        &T_DSC_301,
    ],
    campos: [
        &C_RELOJES_312,
        &C_GENERAL_312,
        &C_HUBP_312,
        &C_DPP_300,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_312,
        &C_OTG_312,
        &[],
        &[],
        &[],
        &C_DIG_301,
        &C_PATAS_312,
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x100),
        afmt_energia: Sitio(2, 0x2087, 0x100),
        ogam: Sitio(3, 0x100, 0x80),
        matriz: Sitio(3, 0x14a, 0x80),
        det: Sitio(2, 0x4cc, 0x1),
        compbuf: Sitio(2, 0x4cb, 0x0),
        razon_pixel: Sitio(0, 0, 0),
        fifo: Sitio(0, 0, 0),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0x89, 0x2),
        panel: Sitio(2, 0x2f14, 0x6c),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.1.4.
pub static DCN_3_1_4: Tabla = Tabla {
    tramos: [
        &T_RELOJES_312,
        &T_GENERAL_314,
        &T_HUBP_301,
        &T_DPP_301,
        &T_MPCC_301,
        &T_CERROJO_301,
        &T_MPC_301,
        &T_OGAM_301,
        &T_CSC_312,
        &T_OPP_301,
        &T_DSCRM_314,
        &T_ODM_301,
        &T_OTG_314,
        &T_I2C_200,
        &T_HPD_302,
        &T_AUX_302,
        &T_DIG_314,
        &T_PATAS_312,
        &[],
        &T_DSC_314,
    ],
    campos: [
        &C_RELOJES_314,
        &C_GENERAL_312,
        &C_HUBP_312,
        &C_DPP_300,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_312,
        &C_OTG_314,
        &[],
        &[],
        &[],
        &C_DIG_314,
        &C_PATAS_312,
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x100),
        afmt_energia: Sitio(2, 0x2087, 0x100),
        ogam: Sitio(3, 0x100, 0x80),
        matriz: Sitio(3, 0x14a, 0x80),
        det: Sitio(2, 0x4bb, 0x1),
        compbuf: Sitio(2, 0x4ba, 0x0),
        razon_pixel: Sitio(1, 0x6f, 0x0),
        fifo: Sitio(2, 0x2091, 0x100),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0x89, 0x2),
        panel: Sitio(2, 0x2f14, 0x6c),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.1.5.
pub static DCN_3_1_5: Tabla = Tabla {
    tramos: [
        &T_RELOJES_312,
        &T_GENERAL_312,
        &T_HUBP_301,
        &T_DPP_301,
        &T_MPCC_301,
        &T_CERROJO_301,
        &T_MPC_301,
        &T_OGAM_301,
        &T_CSC_312,
        &T_OPP_301,
        &T_DSCRM_301,
        &T_ODM_301,
        &T_OTG_301,
        &T_I2C_200,
        &T_HPD_302,
        &T_AUX_302,
        &T_DIG_312,
        &T_PATAS_312,
        &[],
        &T_DSC_301,
    ],
    campos: [
        &C_RELOJES_312,
        &C_GENERAL_312,
        &C_HUBP_312,
        &C_DPP_300,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_312,
        &C_OTG_312,
        &C_I2C_300,
        &[],
        &[],
        &C_DIG_315,
        &C_PATAS_315,
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x100),
        afmt_energia: Sitio(2, 0x2087, 0x100),
        ogam: Sitio(3, 0x100, 0x80),
        matriz: Sitio(3, 0x14a, 0x80),
        det: Sitio(2, 0x4cc, 0x1),
        compbuf: Sitio(2, 0x4cb, 0x0),
        razon_pixel: Sitio(0, 0, 0),
        fifo: Sitio(0, 0, 0),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0x89, 0x2),
        panel: Sitio(2, 0x2f14, 0x6c),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.1.6.
pub static DCN_3_1_6: Tabla = Tabla {
    tramos: [
        &T_RELOJES_312,
        &T_GENERAL_312,
        &T_HUBP_301,
        &T_DPP_301,
        &T_MPCC_301,
        &T_CERROJO_301,
        &T_MPC_301,
        &T_OGAM_301,
        &T_CSC_312,
        &T_OPP_301,
        &T_DSCRM_301,
        &T_ODM_301,
        &T_OTG_301,
        &T_I2C_200,
        &T_HPD_302,
        &T_AUX_302,
        &T_DIG_312,
        &T_PATAS_312,
        &[],
        &T_DSC_301,
    ],
    campos: [
        &C_RELOJES_312,
        &C_GENERAL_312,
        &C_HUBP_312,
        &C_DPP_300,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_312,
        &C_OTG_312,
        &C_I2C_300,
        &[],
        &[],
        &C_DIG_316,
        &C_PATAS_315,
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x100),
        afmt_energia: Sitio(2, 0x2087, 0x100),
        ogam: Sitio(3, 0x100, 0x80),
        matriz: Sitio(3, 0x14a, 0x80),
        det: Sitio(2, 0x4cc, 0x1),
        compbuf: Sitio(2, 0x4cb, 0x0),
        razon_pixel: Sitio(0, 0, 0),
        fifo: Sitio(0, 0, 0),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0x89, 0x2),
        panel: Sitio(2, 0x2f14, 0x6c),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.2.0.
pub static DCN_3_2_0: Tabla = Tabla {
    tramos: [
        &T_RELOJES_312,
        &T_GENERAL_320,
        &T_HUBP_320,
        &T_DPP_320,
        &T_MPCC_320,
        &T_CERROJO_320,
        &T_MPC_320,
        &T_OGAM_320,
        &T_CSC_320,
        &T_OPP_301,
        &T_DSCRM_314,
        &T_ODM_301,
        &T_OTG_314,
        &T_I2C_200,
        &T_HPD_302,
        &T_AUX_302,
        &T_DIG_314,
        &T_PATAS_312,
        &[],
        &T_DSC_314,
    ],
    campos: [
        &C_RELOJES_314,
        &C_GENERAL_320,
        &C_HUBP_320,
        &C_DPP_320,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_312,
        &C_OTG_314,
        &C_I2C_300,
        &[],
        &[],
        &C_DIG_320,
        &C_PATAS_315,
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x100),
        afmt_energia: Sitio(2, 0x2087, 0x100),
        ogam: Sitio(3, 0xa8, 0x5e),
        matriz: Sitio(3, 0xf2, 0x5e),
        det: Sitio(2, 0x4bb, 0x1),
        compbuf: Sitio(2, 0x4ba, 0x0),
        razon_pixel: Sitio(1, 0x6f, 0x0),
        fifo: Sitio(2, 0x2091, 0x100),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0x89, 0x2),
        panel: Sitio(0, 0, 0),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.2.1.
pub static DCN_3_2_1: Tabla = Tabla {
    tramos: [
        &T_RELOJES_312,
        &T_GENERAL_320,
        &T_HUBP_320,
        &T_DPP_320,
        &T_MPCC_320,
        &T_CERROJO_320,
        &T_MPC_320,
        &T_OGAM_320,
        &T_CSC_320,
        &T_OPP_301,
        &T_DSCRM_314,
        &T_ODM_301,
        &T_OTG_314,
        &T_I2C_200,
        &T_HPD_302,
        &T_AUX_302,
        &T_DIG_314,
        &T_PATAS_312,
        &[],
        &T_DSC_314,
    ],
    campos: [
        &C_RELOJES_314,
        &C_GENERAL_320,
        &C_HUBP_320,
        &C_DPP_320,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_312,
        &C_OTG_314,
        &C_I2C_300,
        &[],
        &[],
        &C_DIG_320,
        &C_PATAS_315,
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x100),
        afmt_energia: Sitio(2, 0x2087, 0x100),
        ogam: Sitio(3, 0xa8, 0x5e),
        matriz: Sitio(3, 0xf2, 0x5e),
        det: Sitio(2, 0x4bb, 0x1),
        compbuf: Sitio(2, 0x4ba, 0x0),
        razon_pixel: Sitio(1, 0x6f, 0x0),
        fifo: Sitio(2, 0x2091, 0x100),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0x89, 0x2),
        panel: Sitio(0, 0, 0),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.5.0.
pub static DCN_3_5_0: Tabla = Tabla {
    tramos: [
        &T_RELOJES_350,
        &T_GENERAL_350,
        &T_HUBP_320,
        &T_DPP_320,
        &T_MPCC_320,
        &T_CERROJO_320,
        &T_MPC_320,
        &T_OGAM_320,
        &T_CSC_320,
        &T_OPP_301,
        &T_DSCRM_314,
        &T_ODM_301,
        &T_OTG_350,
        &T_I2C_200,
        &T_HPD_302,
        &T_AUX_302,
        &T_DIG_350,
        &T_PATAS_312,
        &[],
        &T_DSC_314,
    ],
    campos: [
        &C_RELOJES_314,
        &C_GENERAL_350,
        &C_HUBP_350,
        &C_DPP_320,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_312,
        &C_OTG_350,
        &C_I2C_350,
        &[],
        &[],
        &C_DIG_350,
        &C_PATAS_312,
        &[],
        &C_DSC_350,
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x124),
        afmt_energia: Sitio(2, 0x2087, 0x124),
        ogam: Sitio(3, 0xa8, 0x5e),
        matriz: Sitio(3, 0xf2, 0x5e),
        det: Sitio(2, 0x4bb, 0x1),
        compbuf: Sitio(2, 0x4ba, 0x0),
        razon_pixel: Sitio(1, 0x6f, 0x0),
        fifo: Sitio(2, 0x209b, 0x124),
        fe_reloj: Sitio(2, 0x2094, 0x124),
        be_reloj: Sitio(2, 0x20bb, 0x124),
        mapa: Sitio(2, 0x1f0d, 0x1),
        dppclk: Sitio(1, 0xa8, 0x0),
        paro_v: Sitio(2, 0x1b34, 0x80),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0x89, 0x2),
        panel: Sitio(2, 0x2f14, 0x6c),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.5.1.
pub static DCN_3_5_1: Tabla = Tabla {
    tramos: [
        &T_RELOJES_350,
        &T_GENERAL_350,
        &T_HUBP_320,
        &T_DPP_320,
        &T_MPCC_320,
        &T_CERROJO_320,
        &T_MPC_320,
        &T_OGAM_320,
        &T_CSC_320,
        &T_OPP_301,
        &T_DSCRM_314,
        &T_ODM_301,
        &T_OTG_350,
        &T_I2C_200,
        &T_HPD_302,
        &T_AUX_302,
        &T_DIG_350,
        &T_PATAS_312,
        &[],
        &T_DSC_314,
    ],
    campos: [
        &C_RELOJES_314,
        &C_GENERAL_350,
        &C_HUBP_350,
        &C_DPP_320,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_312,
        &C_OTG_350,
        &C_I2C_350,
        &[],
        &[],
        &C_DIG_350,
        &C_PATAS_312,
        &[],
        &C_DSC_350,
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x124),
        afmt_energia: Sitio(2, 0x2087, 0x124),
        ogam: Sitio(3, 0xa8, 0x5e),
        matriz: Sitio(3, 0xf2, 0x5e),
        det: Sitio(2, 0x4bb, 0x1),
        compbuf: Sitio(2, 0x4ba, 0x0),
        razon_pixel: Sitio(1, 0x6f, 0x0),
        fifo: Sitio(2, 0x209b, 0x124),
        fe_reloj: Sitio(2, 0x2094, 0x124),
        be_reloj: Sitio(2, 0x20bb, 0x124),
        mapa: Sitio(2, 0x1f0d, 0x1),
        dppclk: Sitio(1, 0xa8, 0x0),
        paro_v: Sitio(2, 0x1b34, 0x80),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0x89, 0x2),
        panel: Sitio(2, 0x2f14, 0x6c),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 3.6.0.
pub static DCN_3_6_0: Tabla = Tabla {
    tramos: [
        &T_RELOJES_350,
        &T_GENERAL_350,
        &T_HUBP_320,
        &T_DPP_320,
        &T_MPCC_320,
        &T_CERROJO_320,
        &T_MPC_320,
        &T_OGAM_320,
        &T_CSC_320,
        &T_OPP_301,
        &T_DSCRM_314,
        &T_ODM_301,
        &T_OTG_350,
        &T_I2C_200,
        &T_HPD_302,
        &T_AUX_302,
        &T_DIG_350,
        &T_PATAS_312,
        &[],
        &T_DSC_314,
    ],
    campos: [
        &C_RELOJES_314,
        &C_GENERAL_350,
        &C_HUBP_350,
        &C_DPP_320,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_312,
        &C_OTG_350,
        &C_I2C_350,
        &[],
        &[],
        &C_DIG_350,
        &C_PATAS_312,
        &[],
        &C_DSC_350,
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x124),
        afmt_energia: Sitio(2, 0x2087, 0x124),
        ogam: Sitio(3, 0xa8, 0x5e),
        matriz: Sitio(3, 0xf2, 0x5e),
        det: Sitio(2, 0x4bb, 0x1),
        compbuf: Sitio(2, 0x4ba, 0x0),
        razon_pixel: Sitio(1, 0x6f, 0x0),
        fifo: Sitio(2, 0x209b, 0x124),
        fe_reloj: Sitio(2, 0x2094, 0x124),
        be_reloj: Sitio(2, 0x20bb, 0x124),
        mapa: Sitio(2, 0x1f0d, 0x1),
        dppclk: Sitio(1, 0xa8, 0x0),
        paro_v: Sitio(2, 0x1b34, 0x80),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0x89, 0x2),
        panel: Sitio(2, 0x2f14, 0x6c),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 4.1.
pub static DCN_4_1_0: Tabla = Tabla {
    tramos: [
        &T_RELOJES_350,
        &T_GENERAL_410,
        &T_HUBP_410,
        &T_DPP_410,
        &T_MPCC_320,
        &T_CERROJO_410,
        &T_MPC_410,
        &T_OGAM_410,
        &T_CSC_410,
        &T_OPP_301,
        &T_DSCRM_314,
        &T_ODM_410,
        &T_OTG_350,
        &T_I2C_200,
        &T_HPD_410,
        &T_AUX_410,
        &T_DIG_410,
        &T_PATAS_312,
        &T_FISICO_410,
        &T_DSC_410,
    ],
    campos: [
        &C_RELOJES_410,
        &C_GENERAL_410,
        &C_HUBP_410,
        &C_DPP_410,
        &C_MPCC_300,
        &[],
        &C_MPC_300,
        &C_OGAM_300,
        &C_CSC_300,
        &[],
        &[],
        &C_ODM_312,
        &C_OTG_350,
        &C_I2C_410,
        &[],
        &[],
        &C_DIG_410,
        &C_PATAS_315,
        &[],
        &C_DSC_350,
    ],
    propios: Propios {
        vpg: Sitio(2, 0x2068, 0x124),
        afmt_energia: Sitio(2, 0x2087, 0x124),
        ogam: Sitio(3, 0x7e, 0x5e),
        matriz: Sitio(3, 0xc8, 0x5e),
        det: Sitio(2, 0x4bb, 0x1),
        compbuf: Sitio(2, 0x4ba, 0x0),
        razon_pixel: Sitio(1, 0x6f, 0x0),
        fifo: Sitio(2, 0x209b, 0x124),
        fe_reloj: Sitio(2, 0x2094, 0x124),
        be_reloj: Sitio(2, 0x20bb, 0x124),
        mapa: Sitio(2, 0x1f0d, 0x1),
        dppclk: Sitio(1, 0xa8, 0x0),
        paro_v: Sitio(2, 0x1b34, 0x80),
        dominio: Sitio(2, 0x80, 0x2),
        dominio_dsc: Sitio(2, 0x89, 0x2),
        panel: Sitio(0, 0, 0),
        dsc_dto: Sitio(1, 0x6c, 0x1),
    },
};
/// DCN 1.0.
pub static DCN_1_0: Tabla = Tabla {
    tramos: [
        &T_RELOJES_10,
        &T_GENERAL_10,
        &T_HUBP_10,
        &T_DPP_10,
        &T_MPCC_10,
        &[],
        &T_MPC_10,
        &[],
        &[],
        &T_OPP_10,
        &[],
        &T_ODM_10,
        &T_OTG_10,
        &T_I2C_200,
        &T_HPD_200,
        &T_AUX_200,
        &T_DIG_10,
        &T_PATAS_10,
        &[],
        &[],
    ],
    campos: [
        &C_RELOJES_10,
        &C_GENERAL_10,
        &C_HUBP_10,
        &C_DPP_10,
        &C_MPCC_10,
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &C_OTG_10,
        &[],
        &[],
        &C_AUX_10,
        &C_DIG_10,
        &C_PATAS_10,
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(0, 0, 0),
        afmt_energia: Sitio(0, 0, 0),
        ogam: Sitio(0, 0, 0),
        matriz: Sitio(0, 0, 0),
        det: Sitio(0, 0, 0),
        compbuf: Sitio(0, 0, 0),
        razon_pixel: Sitio(0, 0, 0),
        fifo: Sitio(0, 0, 0),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(2, 0x8a, 0x2),
        dominio_dsc: Sitio(0, 0, 0),
        panel: Sitio(0, 0, 0),
        dsc_dto: Sitio(0, 0, 0),
    },
};
/// DCE 12.
pub static DCE_12_0: Tabla = Tabla {
    tramos: [
        &T_RELOJES_12,
        &T_GENERAL_12,
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &T_OPP_12,
        &[],
        &[],
        &T_OTG_12,
        &T_I2C_12,
        &T_HPD_12,
        &T_AUX_12,
        &T_DIG_12,
        &T_PATAS_12,
        &[],
        &[],
    ],
    campos: [
        &C_RELOJES_12,
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &C_OPP_12,
        &[],
        &[],
        &C_OTG_12,
        &[],
        &[],
        &C_AUX_10,
        &C_DIG_12,
        &C_PATAS_10,
        &[],
        &[],
    ],
    propios: Propios {
        vpg: Sitio(0, 0, 0),
        afmt_energia: Sitio(0, 0, 0),
        ogam: Sitio(0, 0, 0),
        matriz: Sitio(0, 0, 0),
        det: Sitio(0, 0, 0),
        compbuf: Sitio(0, 0, 0),
        razon_pixel: Sitio(0, 0, 0),
        fifo: Sitio(0, 0, 0),
        fe_reloj: Sitio(0, 0, 0),
        be_reloj: Sitio(0, 0, 0),
        mapa: Sitio(0, 0, 0),
        dppclk: Sitio(0, 0, 0),
        paro_v: Sitio(0, 0, 0),
        dominio: Sitio(0, 0, 0),
        dominio_dsc: Sitio(0, 0, 0),
        panel: Sitio(0, 0, 0),
        dsc_dto: Sitio(0, 0, 0),
    },
};
